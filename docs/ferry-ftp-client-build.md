# Ferry — download-only SFTP/FTP client: build brief for a coding agent

Ferry is a **new** desktop app in **Rust + Slint** for Fedora 44 (GNOME, Wayland). It connects to a server over **SFTP** (main) or **FTPS/FTP**, shows only the drives you allow on that server, and **copies files from the server to this computer. It never writes to the server.**

Build it in **twelve commits**, in the order below. Code is given where the shape matters. Crate APIs marked **Verify** were written from memory: check them against the version you install, keep the intent, and note any difference in your report.

**Design canvas:** https://claude.ai/artifact/1ZwLVuTGxiRiJ4HDRy4ifJ

| Board | Used for |
|---|---|
| **A+B · Combined (local drives + remote tiles)** | The main window, which is the whole app (§8–§10) |
| A · Commander, B · Browser, C · Sites & Sync | Earlier directions. **Don't build these.** Only the Combined board counts |

---

## Decisions (from the 2026-12-08 design session)

- **Download only.** No upload, mkdir, delete, rename or chmod anywhere: not in the core API, not in the UI, not in the CLI. Remote files are opened **read-only**. The server account should also be read-only (see "Server setup" at the end), but the app must not depend on that.
- **Layout:** remote server on the **left**, "This computer" on the **right**. Files flow left to right.
- **No drag and drop.** Copying is **select, then copy**: click to select (Ctrl and Shift for more), then press **Copy to This computer**, the arrow button in the strip between the panes, **Enter**, or double-click a file. Folders open on double-click.
- **Allowed drives per site.** Each site lists its remote **roots** (for example Media 1 = `/mnt/media1`, Media 2 = `/mnt/media2`). The remote pane shows only those, as a drive switcher, and the core refuses any path outside them.
- **Local drives** show as cards with a usage ring, free/total, and a bar split into Video, Images, Code & docs, and System & other.
- **Protocols:** SFTP through `russh` + `russh-sftp`; FTPS (explicit TLS) and plain FTP through `suppaftp` (tokio + rustls). Plain FTP is allowed but labelled **Unencrypted** in amber.
- **Toolkit:** Slint, same as tvdash. Dark theme from the Combined board. Fixed accent `#f28c38`.
- **Credentials** go in the system keyring (`keyring` crate), never in the config file. SSH key auth is preferred; passwords are supported.
- **Downloads** go to a `.part` file and are renamed when complete; interrupted downloads resume. Free space is checked before a copy starts.
- **Error log and log reader:** a rolling log file plus an in-app reader in the Log tab (Commit 11).
- **Packaging:** a `.deb` (Pop!_OS, the dev machine) and an `.rpm` (Fedora 44, the target), each with a `.desktop` file and icon (Commit 12).
- **Licence:** Slint is used under its royalty-free licence (personal, non-commercial). Ferry shows an **About** dialog with Slint's `AboutSlint` attribution.

---

## Ground rules

- **Repository:** the existing `media-downloader-app` repo (GitHub `Wolvie1975/media-downloader-app`), on branch `feature/ferry`. The workspace sits at the repo root. One commit per section below, with the commit message given. Don't push unless asked.
- **Dev machine is Pop!_OS 26.04 (COSMIC, Wayland); target is Fedora 44 (GNOME, Wayland).** Both have glibc 2.43, so binaries built on Pop run on Fedora. Don't depend on anything GNOME- or COSMIC-specific.
- **Edition 2024**, stable toolchain. `rustfmt.toml`: `max_width = 120`. Run `cargo fmt` on this new code (it's a fresh repo).
- **Dependencies:** add with `cargo add` so you get current versions. List the exact versions in your final report. Don't add crates beyond the ones named here without saying why.
- **No `unwrap()` / `expect()`** outside tests and `main` startup. Errors use `thiserror` in the core and `anyhow` in the binaries.
- **Logging:** `tracing` + `tracing-subscriber`, level from `FERRY_LOG` (default `info`). **Never log passwords or key passphrases.**
- **You can't see the screen.** Don't claim visual results. List what needs checking in your final report.
- If an API here doesn't match the crate you installed, make the equivalent change. **Stop and report** if the intent can't be met (above all, if read-only opening or path guarding can't be done).

```bash
cd ~/Development/Environment/Rust_Projects/media-downloader-app
git checkout -b feature/ferry
```

Build packages on Pop!_OS: `sudo apt install libfontconfig1-dev libxkbcommon-dev libdbus-1-dev libssl-dev`. On Fedora: `sudo dnf install fontconfig-devel libxkbcommon-devel dbus-devel openssl-devel`.

---

## Commit 1: Workspace scaffold

```
media-downloader-app/
├── Cargo.toml                 # workspace
├── rustfmt.toml
├── crates/
│   ├── core/                  # ferry-core: protocols, guard, transfers, drives (no UI)
│   ├── cli/                   # ferry-cli: small test tool (sites, ls, get)
│   └── app/                   # ferry: Slint app
│       ├── build.rs           # slint_build::compile("ui/app.slint")
│       └── ui/
└── docs/
    └── server-setup.md        # copy of "Server setup" from this brief
```

Root `Cargo.toml`:

```toml
[workspace]
members = ["crates/core", "crates/cli", "crates/app"]
resolver = "2"

[workspace.package]
version = "0.1.0"
edition = "2024"
license = "MIT"

[workspace.dependencies]
tokio = { version = "1", features = ["rt-multi-thread", "macros", "fs", "io-util", "sync", "time"] }
thiserror = "2"
anyhow = "1"
serde = { version = "1", features = ["derive"] }
toml = "0.8"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
directories = "5"
```

(Replace these with whatever `cargo add` gives you if newer.)

### Check

```bash
cargo check --workspace
```

### Commit message

```
Scaffold workspace: core, cli, app
```

---

## Commit 2: Config, sites and the path guard (`crates/core`)

### 2.1 `config.rs`

Config file: `~/.config/ferry/config.toml` (`directories::ProjectDirs::from("", "", "ferry")`). Created with defaults on first run.

```rust
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub transfers: TransferConfig,
    pub local: LocalConfig,
    /// Last local folder shown in "This computer".
    pub last_local_dir: Option<PathBuf>,
    pub sites: Vec<Site>, // TOML arrays of tables stay last
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TransferConfig {
    pub workers: usize,          // default 2, clamp 1..=4
    pub on_exists: OnExists,     // default Ask
    pub keep_mtime: bool,        // default true: set the local file's mtime to the remote one
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LocalConfig {
    /// Mount points to show as drive cards. Empty = all real drives (§6.1).
    pub drives: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OnExists { Ask, Skip, Overwrite, Rename }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Site {
    pub id: String,              // stable slug, e.g. "media-lan"
    pub name: String,            // "media.lan"
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,               // default from protocol: 22 / 21
    pub user: String,
    pub auth: AuthMethod,
    /// Allowed remote roots. Empty = the whole server (allowed, but the Site Manager warns).
    pub roots: Vec<Root>,
    /// Default local download folder for this site.
    pub download_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Protocol { Sftp, Ftps, Ftp }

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
    pub label: String,           // "Media 1"
    pub path: String,            // "/mnt/media1": absolute, no trailing slash
}
```

`Config::load() -> Result<Config>` and `Config::save(&self) -> Result<()>`. Save goes to a temp file in the same folder, then a rename.

### 2.2 `guard.rs`: the path guard

Every remote path that the core uses goes through `guard`. It's pure and fully tested.

```rust
/// Normalize a remote POSIX path: must be absolute; collapses "//" and "."; resolves "..".
/// Returns Err if ".." would climb above "/".
pub fn normalize(path: &str) -> Result<String, GuardError> { … }

/// The normalized path, if it lies inside one of the site's roots (or the site has no roots).
pub fn guard(roots: &[Root], requested: &str) -> Result<String, GuardError> {
    let p = normalize(requested)?;
    if roots.is_empty() { return Ok(p); }
    let inside = roots.iter().any(|r| p == r.path || p.starts_with(&format!("{}/", r.path)));
    if inside { Ok(p) } else { Err(GuardError::OutsideRoots(p)) }
}

/// The root a path belongs to (for the breadcrumb and drive switcher).
pub fn root_of<'a>(roots: &'a [Root], path: &str) -> Option<&'a Root> { … }

/// Parent of `path`, stopping at its root: Some(parent) or None when `path` is a root.
pub fn parent_within(roots: &[Root], path: &str) -> Option<String> { … }
```

Tests:

```rust
#[test]
fn guard_rules() {
    let roots = vec![
        Root { label: "Media 1".into(), path: "/mnt/media1".into() },
        Root { label: "Media 2".into(), path: "/mnt/media2".into() },
    ];
    assert_eq!(guard(&roots, "/mnt/media1").unwrap(), "/mnt/media1");
    assert_eq!(guard(&roots, "/mnt/media1/Movies/./x.mkv").unwrap(), "/mnt/media1/Movies/x.mkv");
    assert_eq!(guard(&roots, "/mnt/media2//Shows/").unwrap(), "/mnt/media2/Shows");
    assert!(guard(&roots, "/mnt/media1/../../etc/passwd").is_err());
    assert!(guard(&roots, "/mnt/media10/x").is_err());      // prefix trap
    assert!(guard(&roots, "/mnt").is_err());
    assert!(guard(&roots, "relative/path").is_err());
    assert!(guard(&[], "/etc").is_ok());                     // no roots = unrestricted
    assert_eq!(parent_within(&roots, "/mnt/media1/Movies").as_deref(), Some("/mnt/media1"));
    assert_eq!(parent_within(&roots, "/mnt/media1"), None);
}

#[test]
fn config_round_trip() {
    let toml = toml::to_string(&Config::default()).unwrap();
    let back: Config = toml::from_str(&toml).unwrap();
    assert_eq!(back.transfers.workers, 2);
}
```

> **Symlinks:** a link inside a root can point outside it. For SFTP, after `guard`, also call the server's `realpath` (`canonicalize`) on directories before listing them, and `guard` the result again. FTP has no realpath, so FTP relies on the server's chroot (see "Server setup").

### 2.3 `local_names.rs`: safe local file names

Remote names become local file names. Reject or clean anything that could escape the destination folder:

```rust
/// A remote entry name made safe as one local path component.
/// Rejects "", ".", ".." and names containing '/' or '\0'. Replaces control characters with '_'.
pub fn safe_component(name: &str) -> Result<String, GuardError> { … }
```

Test that `"../x"`, `".."`, `"a/b"` and `"a\0b"` are rejected and `"Arrival (2016).mkv"` passes unchanged.

### Check

```bash
cargo test -p ferry-core guard config_round_trip safe_component
```

### Commit message

```
Core: config, sites with allowed roots, path guard

Sites list the remote roots they may show. guard() normalizes every
remote path and refuses anything outside those roots (including the
/mnt/media10 prefix trap). Remote names are cleaned before they
become local file names.
```

---

## Commit 3: The read-only remote API and SFTP (`crates/core`)

### 3.1 `remote.rs`: the trait (read operations only)

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub path: String,           // full normalized path
    pub kind: EntryKind,        // Dir | File | Symlink | Other
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage { pub total: u64, pub free: u64 }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOutcome { pub started_at: u64, pub bytes: u64 }

/// Progress callback: bytes written so far for this file.
pub type ProgressFn = Box<dyn FnMut(u64) + Send>;

/// Everything Ferry can do to a server. There is deliberately no way to write.
#[async_trait::async_trait]
pub trait RemoteFs: Send {
    async fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, RemoteError>;
    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, RemoteError>;
    async fn canonicalize(&mut self, path: &str) -> Result<Option<String>, RemoteError>; // None if unsupported
    /// Stream `path` from byte `offset` into `sink`. Calls `progress` at most every 100 ms.
    /// `started_at` is the offset actually used: 0 if the server could not resume (FTP without REST).
    async fn read_to(&mut self, path: &str, offset: u64,
                     sink: &mut (dyn tokio::io::AsyncWrite + Unpin + Send),
                     progress: &mut ProgressFn,
                     cancel: &tokio_util::sync::CancellationToken) -> Result<ReadOutcome, RemoteError>;
    /// Free space for a root, if the protocol can report it.
    async fn usage(&mut self, root: &str) -> Result<Option<Usage>, RemoteError>;
    async fn close(&mut self);
}

/// Connect using a site's settings. Every path argument above is guarded by the caller (`Session`, §3.3).
pub async fn connect(site: &Site, secrets: &Secrets, hostkeys: &HostKeys) -> Result<Box<dyn RemoteFs>, RemoteError>;
```

> **Review rule:** if you find yourself wanting `write`, `create`, `remove`, `rename`, `mkdir`, `setstat` or an FTP `STOR`/`DELE`/`MKD`/`RNFR`, stop. They don't belong in this app.

### 3.2 `sftp.rs`

- `russh::client::connect` with a `Handler` whose `check_server_key` asks `HostKeys` (§3.4).
- Auth by `AuthMethod`: key file (`russh::keys::load_secret_key(path, passphrase)`), agent, or password. **Verify** the exact russh 0.4x/0.5x function names.
- Open a channel, `request_subsystem(true, "sftp")`, then `russh_sftp::client::SftpSession::new(channel.into_stream())`.
- `list` → `read_dir`. Skip `.` and `..`. Sort: folders first, then by name, case-insensitive.
- `read_to` → open with **`OpenFlags::READ` only**, seek to `offset`, copy in 256 KiB chunks, check `cancel` between chunks.
- `canonicalize` → `SftpSession::canonicalize`.
- `usage` → the `statvfs@openssh.com` extension (`total = f_blocks * f_frsize`, `free = f_bavail * f_frsize`). **Verify** whether `russh-sftp` exposes it (it may be named `fs_info`). If it doesn't, return `Ok(None)` and say so in your report. Don't run `df` over an exec channel: the recommended server setup blocks exec.

### 3.3 `session.rs`: the guarded wrapper the app uses

```rust
/// A connected site. Applies the guard to every call, and canonicalizes directories on SFTP.
pub struct Session { site: Site, fs: Box<dyn RemoteFs> }

impl Session {
    pub async fn open(site: Site, secrets: &Secrets, hostkeys: &HostKeys) -> Result<Self, RemoteError>;
    pub fn roots(&self) -> &[Root];
    pub async fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, RemoteError> {
        let dir = guard(&self.site.roots, dir)?;
        if let Some(real) = self.fs.canonicalize(&dir).await? {
            guard(&self.site.roots, &real)?; // symlink escape check
        }
        let mut entries = self.fs.list(&dir).await?;
        entries.retain(|e| guard(&self.site.roots, &e.path).is_ok());
        Ok(entries)
    }
    // stat, read_to, usage: same guard first
}
```

The app and the transfer engine only ever hold a `Session`, never a bare `RemoteFs`.

### 3.4 `hostkeys.rs`

Trust on first use, stored in `~/.config/ferry/known_hosts` (OpenSSH format, so `ssh-keygen -F` can read it).

- Unknown host → `HostKeyDecision::AskUser { fingerprint_sha256 }`. The app shows it and saves it only when you accept (§9.3).
- Changed key → refuse to connect, with an error that names the old and new fingerprints. No "accept anyway" button.

```rust
pub struct HostKeys { path: PathBuf }            // ~/.config/ferry/known_hosts
pub enum HostKeyDecision { Trusted, AskUser { fingerprint_sha256: String }, Changed { old: String, new: String } }
impl HostKeys {
    pub fn load() -> Result<Self>;
    pub fn check(&self, host: &str, port: u16, key: &PublicKey) -> HostKeyDecision;
    pub fn trust(&self, host: &str, port: u16, key: &PublicKey) -> Result<()>;
}
```

An unknown key makes `connect` fail with `RemoteError::HostKeyUnknown { host, port, fingerprint, pin }`. The app shows the prompt (§9.3); on **Trust and connect** it calls `HostKeys::trust_pin` and connects again. Workers never see this: they only connect to hosts the browsing session already trusted.

### 3.5 `secrets.rs`

```rust
pub struct Secrets; // wraps keyring::Entry::new("ferry", account)
impl Secrets {
    pub fn password(&self, site_id: &str) -> Result<Option<String>>;
    pub fn set_password(&self, site_id: &str, pw: &str) -> Result<()>;
    pub fn key_passphrase(&self, site_id: &str) -> Result<Option<String>>;
    pub fn forget(&self, site_id: &str) -> Result<()>;
}
```

On Fedora this uses the Secret Service (GNOME Keyring). **Verify** which `keyring` feature turns on the Linux backend in the version you install (v3 needs an explicit feature, e.g. `linux-native-sync-persistent` or `sync-secret-service`).

### Tests

- Unit: sort order of `list` results; `Session` refuses a path outside its roots **before** touching the network (use a fake `RemoteFs` that panics if called).
- Unit: a fake `RemoteFs` whose `canonicalize` returns `/etc` makes `Session::list("/mnt/media1/link")` fail.
- Integration (ignored by default, `#[ignore]`): connect to a local `sshd` in a container (§Final verification) and list `/data`.

### Commit message

```
Core: read-only remote API and SFTP

RemoteFs has list, stat, canonicalize, read_to and usage only: there
is no way to write to a server. SFTP opens files with READ only.
Session guards every path, rechecks symlink targets, and drops
entries outside the site's roots. Host keys are trust-on-first-use
and a changed key refuses to connect. Secrets live in the keyring.
```

---

## Commit 4: FTPS and FTP (`crates/core/src/ftp.rs`)

Use `suppaftp` with its tokio + rustls async stream (**Verify** the type and feature names; recent versions call it `AsyncRustlsFtpStream` behind a `tokio-async-rustls` style feature).

- **FTPS:** explicit TLS (`AUTH TLS`) on port 21, then `PBSZ 0` / `PROT P` so the data channel is encrypted too. Implicit FTPS (port 990) is out of scope.
- **FTPS certificates are trust-on-first-use**, like SSH host keys (home servers are usually self-signed): the SHA-256 of the server certificate is pinned in `~/.config/ferry/known_certs` after you accept it, and a different certificate refuses to connect. TLS signatures are still verified.
- **Passive mode** always (EPSV, falling back to PASV).
- `list` → `MLSD` when the server's `FEAT` lists `MLST`; otherwise `LIST` parsed with suppaftp's list parser. Unparseable lines are skipped and logged at `debug`.
- `stat` → `MLST`, else `SIZE` + `MDTM`.
- `read_to` → `TYPE I`, then `REST <offset>` if `offset > 0`, then `RETR`. If the server rejects `REST`, `RETR` from 0 and **drop the first `offset` bytes** of the stream, so the sink still receives bytes from `offset` on (same network cost as restarting, and the engine needs no special case). `ReadOutcome::started_at` reports 0 so the log can say so.
- `canonicalize` → `Ok(None)`. `usage` → `Ok(None)`; the UI hides the remote usage bar for FTP sites.
- **Never send** `STOR`, `APPE`, `DELE`, `MKD`, `RMD`, `RNFR`, `RNTO` or `SITE`. Add a unit test that greps this file's source (`include_str!`) for those commands and fails if it finds any.
- Plain FTP: the same code without TLS. `Protocol::Ftp` sites get an `insecure: true` flag on their status so the UI can show **Unencrypted**.

### Commit message

```
Core: FTPS and FTP (read-only)

Explicit FTPS with a protected data channel, passive mode, MLSD with
a LIST fallback, and resumable RETR. FTP reports no free space. A
test fails if a write command ever appears in the FTP module.
```

---

## Commit 5: The transfer engine (`crates/core/src/transfer.rs`)

### 5.1 Types

```rust
pub type JobId = u64;

#[derive(Debug, Clone)]
pub struct Job {
    pub id: JobId,
    pub site_id: String,
    pub remote: String,         // file path (folders are expanded before queueing, §5.3)
    pub local_dir: PathBuf,     // destination folder on this computer
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub on_exists: Option<OnExists>, // set by ResolveExists; None = config
}

pub enum Command {
    /// Copy remote files and folders into `local_dir`; folders are expanded in the engine (§5.3)
    /// so the UI's browsing session is never blocked.
    Copy { site_id: String, items: Vec<RemoteEntry>, local_dir: PathBuf },
    Enqueue(Vec<Job>),
    Cancel(JobId),
    CancelAll,
    Retry(JobId),
    ResolveExists(JobId, OnExists), // answer to Event::Exists
}

pub enum Event {
    Scanning { files: usize, path: String },
    Queued(Job),                              // the whole job, so the UI can draw its row
    Started(JobId),
    Progress { id: JobId, done: u64, total: Option<u64>, bytes_per_sec: u64 },
    Exists { id: JobId, local: PathBuf },     // only when on_exists = Ask
    Skipped { id: JobId, local: PathBuf },    // on_exists = Skip
    Done { id: JobId, local: PathBuf },
    Failed { id: JobId, error: String, retryable: bool },
    Cancelled(JobId),
    NotEnoughSpace { needed: u64, free: u64, dir: PathBuf }, // whole batch refused
    CopyFailed { error: String },             // a Copy couldn't be scanned
    BatchQueued { count: usize, bytes: u64 }, // after a batch's Queued events
}

/// Opens a fresh Session for a site id. Used by workers; never prompts the user.
pub type SessionFactory =
    Arc<dyn Fn(String) -> BoxFuture<'static, Result<Session, RemoteError>> + Send + Sync>;

pub fn spawn_engine(cfg: TransferConfig, sessions: SessionFactory)
    -> (mpsc::UnboundedSender<Command>, mpsc::UnboundedReceiver<Event>);
/// Same, with injectable free space for tests.
pub fn spawn_engine_with(cfg: TransferConfig, sessions: SessionFactory, free_space: FreeSpaceFn) -> …;
```

### 5.2 Rules

- **Workers:** `cfg.workers` tasks. **Each worker opens its own `Session`** (FTP allows one transfer per control connection; SFTP gets parallel channels). The browsing session in the UI is separate.
- **Free space first:** before queueing a batch, sum the known sizes and compare with the free space of `local_dir`'s filesystem (`fs4::available_space` or `nix::sys::statvfs`). Not enough → `NotEnoughSpace`, nothing queued.
- **`.part` files:** download to `<name>.part` in `local_dir`. On success: `fsync`, set mtime if `keep_mtime` (`std::fs::File::set_times`; `filetime`'s setter is deprecated), then rename to the final name. On cancel: keep the `.part` so a retry resumes.
- **Resume:** if `<name>.part` exists and is smaller than the remote size, start at its length. If `read_to` reports `started_at == 0` for a non-zero offset, log a warning (the bytes were skipped in the stream; the `.part` is still correct).
- **Already exists:** follow `on_exists`. `Rename` → `Name (1).ext`, `Name (2).ext`, …
- **Retry:** one automatic retry after 3 s for network errors (`retryable: true`), then `Failed`. Guard and permission errors aren't retried.
- **Speed:** a 3-second moving average. Progress events at most 10 per second per job.

### 5.3 Folders

Copying a folder expands it into file jobs **inside the core** (`expand_dir(session, path) -> Vec<Job>`): walk it with `Session::list` (so every entry is guarded), recreate the folder structure under `local_dir` with `safe_component` names, and skip symlinks. Show "Scanning Collections… 214 files" while it walks (an `Event::Scanning` variant is fine).

### Tests

Use a fake `RemoteFs` that serves bytes from memory, plus `tempfile`:

- Full download produces the right bytes and no `.part` remains.
- Cancel mid-file leaves a `.part`; retry resumes from its length (the fake records the requested offset).
- `NotEnoughSpace` when the batch is larger than a fake free-space value (make free space injectable).
- `on_exists = Rename` produces `x (1).mkv`.
- A folder expands with nested paths, and a remote name `..` is refused.

### Commit message

```
Core: transfer engine

Workers with their own connections, free-space check before a batch,
.part files renamed on success, resume from the .part length, one
automatic retry, and folder expansion through the guarded session.
```

---

## Commit 6: Local drives (`crates/core/src/drives.rs`)

### 6.1 Drive list

```rust
pub struct LocalDrive {
    pub label: String,        // "Fedora", "Storage": the mount's last path part, "/" → the OS name
    pub mount: PathBuf,       // "/", "/mnt/storage"
    pub mounts: Vec<PathBuf>, // every mount of the device, e.g. ["/", "/home"]
    pub device: String,       // "nvme0n1p3", "sda1"
    pub fs: String,           // "btrfs", "ext4"
    pub kind: DriveKind,      // Ssd | Hdd | Removable | Unknown
    pub total: u64,
    pub free: u64,
}

pub fn local_drives() -> Vec<LocalDrive>;
```

- Source: `sysinfo::Disks::new_with_refreshed_list()`.
- **Keep only real drives:** drop `tmpfs`, `devtmpfs`, `overlay`, `squashfs`, `efivarfs`, `vfat` system partitions, `/boot*`, `/recovery` (Pop!_OS), `/var/lib/snapd/*`, Flatpak mounts, and duplicate btrfs subvolumes of the same device (keep the shortest mount path, usually `/`). Fedora's `/home` is a btrfs subvolume of the root device, so it collapses into "Fedora".
- `kind` from `sysinfo` disk kind, or `/sys/block/<dev>/queue/rotational`.
- A setting can pin which drives show (`[local] drives = ["/", "/mnt/storage"]`). Empty = all real drives.

### 6.2 Category breakdown (background, cached)

```rust
pub struct Breakdown { pub video: u64, pub images: u64, pub docs: u64, pub other: u64, pub scanned_at: SystemTime }

/// Walks every mount of the drive (btrfs subvolumes such as Fedora's /home have their own
/// device id, so a same-filesystem walk of / alone would miss them) on a low-priority thread,
/// sending partial results every second.
pub fn scan_breakdown(drive: &LocalDrive, tx: mpsc::UnboundedSender<(PathBuf, Breakdown, bool /* finished */)>);
```

- `walkdir` with `same_file_system(true)`. Skip `/proc`, `/sys`, `/dev`, `/run`, and anything you can't read (silently).
- By extension. Video: mkv mp4 m4v avi mov webm ts wmv. Images: jpg jpeg png gif webp heic raw cr2 nef tif tiff. Code & docs: rs ts js cs cpp h py md txt pdf doc docx xls xlsx odt json toml yaml. Everything else counts as **other**, which is `used - (video + images + docs)`, so the bar always adds up to the used space.
- Cache in `~/.cache/ferry/breakdown.json`, keyed by mount. Show the cached result at once; rescan when it's older than 24 h, and after a download finishes on that drive (debounced to once per 10 minutes).
- Scan at low priority: `nice`-equivalent via `libc::setpriority` on the scan thread if available. Never block the UI.

### Tests

- The filter keeps `/` and `/mnt/storage` and drops `tmpfs`, `/boot/efi`, and a second btrfs mount of the same device (feed it fake mount records).
- Classification of a few file names; "other" never goes negative.

### Commit message

```
Core: local drives and category breakdown

Lists real drives only (no tmpfs, boot, snap or duplicate btrfs
subvolumes) with size and free space. A background, cached scan
splits used space into video, images, code & docs and other.
```

---

## Commit 7: `ferry-cli` (test tool)

A small CLI to exercise the core without the UI. **Read-only like everything else.**

```
ferry-cli sites                              # list configured sites
ferry-cli ls <site-id> [remote-path]         # defaults to the first root
ferry-cli get <site-id> <remote-path> <local-dir>   # file or folder, with a progress line
ferry-cli drives                             # local drives with free/total
```

Use `clap` (derive). `get` runs through the transfer engine, not a shortcut, so it tests the real path.

### Commit message

```
CLI: sites, ls, get, drives
```

---

## Commit 8: The main window (`crates/app`): layout and look

Match the **Combined** board. Window: default 1280 × 800, minimum 1024 × 680, title "Ferry".

### 8.1 Theme (`ui/theme.slint`)

```slint
export global Theme {
    out property <color> bg: #15181d;
    out property <color> bar: #0f1115;          // title bar
    out property <color> panel: #1a1d23;        // cards, tiles, path bars
    out property <color> queue-bg: #111318;
    out property <color> line: #262a31;         // borders
    out property <color> line-strong: #333944;  // input/button borders
    out property <color> track: #2b3038;        // empty part of bars and rings
    out property <color> text: #e6e8eb;
    out property <color> muted: #9aa1ab;
    out property <color> accent: #f28c38;
    out property <color> accent-ink: #0f1115;   // text on accent
    out property <color> selected: #1f2a38;
    out property <color> selected-line: #4f7db3;
    out property <color> row-selected: #23364d;
    out property <color> folder: #e8b84a;
    out property <color> danger: #f2665a;       // ring/bar at ≥ 85 % used
    out property <color> ok: #5fd39a;
    out property <color> info: #7cc4ff;         // DOWNLOAD label
    out property <color> cat-video: #f28c38;
    out property <color> cat-images: #4fb3ff;
    out property <color> cat-docs: #5fd39a;
    out property <color> cat-other: #8b93a1;
    out property <length> radius: 8px;
}
```

Font: Inter if installed, else the system sans. File sizes and paths: JetBrains Mono if installed, else monospace.

### 8.2 Regions (top to bottom, left to right)

| Region | Size | Contents |
|---|---|---|
| Title bar | 40 px | Accent square, **Ferry**, "— <site> (<protocol>)", then right-aligned: connect field (`sftp://user@host:port`, monospace) + **Go**, **Site Manager** |
| Remote pane | flexible, left | Header row: site name in caps, **drive switcher** (one button per root: name, 60 px usage bar, "<free> free"), right-aligned **Read-only** badge with lock icon. Path row: breadcrumb (root label / folder / …), item count and size, then right-aligned **selection summary** + **Copy to This computer →** (accent). Then the tile grid |
| Arrow strip | 44 px | Dashed guide lines, round → button, vertical label (§10.2) |
| Local pane | 480 px, right | "THIS COMPUTER" + "N drives · X free"; drive cards (2 per row); category legend; path bar; file list (Name, Size, Modified) |
| Queue | 150 px | Tabs: Queue (n), Completed (n), Failed (n), Log; right: "N workers · speed". Rows: DOWNLOAD label (info blue), "remote → local" (monospace, ellipsized), progress bar (accent), speed, time left |

- **Tile grid:** 4 columns at the default width (`max(2, floor(width / 180px))`). Each tile: 44 px icon area (folder tint `#2a2518`, file tint `#20242b`), name (ellipsized), meta line ("14.6 GB · Dec 6" or "14 folders"). Selected: `Theme.selected` fill, 2 px `Theme.selected-line` border.
- **Large folders:** build the grid on a `ListView` of rows (each row holds up to N tiles) so only visible rows render. Folders with 5,000+ entries must scroll smoothly.
- **Drive card:** 56 px ring (8 px stroke, `Theme.track` behind, accent or `danger` at ≥ 85 %), percent in the middle, name (14 px / 600), mount + device (11 px mono, muted), "<free> free of <total>", 8 px category bar, a meta line ("NVMe SSD · btrfs"). The selected card (the drive whose folder is open) gets `Theme.selected` + 1 px `selected-line`. Click a card → open its mount point (or the last folder used on it).
- Draw the ring with a Slint `Path` arc (two arcs: track, then value). **Verify** the arc commands in your Slint version.
- **FTP sites:** hide usage bars in the drive switcher (no free-space data) and show an amber **Unencrypted** badge next to Read-only for `Protocol::Ftp`.

### 8.3 App structure (`crates/app/src`)

```
main.rs        // tokio runtime on its own threads, Slint on the main thread
state.rs       // AppState: config, current session, selection, queue model
bridge.rs      // core → UI: slint::invoke_from_event_loop for every update
remote_view.rs // listing, navigation, selection
local_view.rs  // drives, local listing
queue_view.rs  // engine events → queue model
```

- Slint `VecModel`s for tiles, local rows, drives, queue rows. Update models in place (set row data) rather than replacing the whole model on every progress event.
- **Progress updates:** coalesce engine events and push to the UI at most 10 times per second in total.

### Check

```bash
cargo run -p ferry   # window opens with sample data if no site is configured (see §8.4)
```

### 8.4 First run

No sites configured → the remote pane shows a centered card, "Add a server to get started", with **Add site** (opens the Site Manager, §9). The local pane works as normal.

### Commit message

```
App: main window layout and theme

Remote pane (drive switcher, breadcrumb, tile grid) on the left,
arrow strip, This computer (drive cards with usage ring and category
bar, file list) on the right, transfer queue at the bottom. Large
folders use a virtualized grid.
```

---

## Commit 9: Connecting and the Site Manager

### 9.1 Site Manager (dialog)

Fields: Name, Protocol (SFTP / FTPS / FTP), Host, Port, User, Auth (Password / Key file / SSH agent), password or key path + passphrase, **Allowed drives** (a list of label + path rows, **Add drive**, remove), Download folder (folder picker via `rfd`).

- **Test connection** connects, lists each root, and shows ✓ or the error per root. A root that doesn't exist or can't be listed is shown in amber.
- **Browse…** next to a root path opens a small remote folder picker (starts at `/` only during setup in this dialog, using an unrestricted `Session` that's discarded afterwards).
- Saving writes `config.toml` and the keyring. Passwords never touch the config file.
- Empty Allowed drives shows an amber note: "Ferry will show the whole server."
- Port is optional: empty means the protocol's standard port (22 for SFTP, 21 for FTPS/FTP), as in FileZilla.
- **Import from FileZilla…** (`crates/core/src/filezilla.rs`, parsed with `roxmltree`, saved passwords decoded with `base64`) reads `~/.config/filezilla/sitemanager.xml` (or the old `~/.filezilla/` or Flatpak location), or asks for a file (for example a File › Export from another computer). Sites inside folders become "Folder / Name". Mapping: SFTP → SFTP; "FTP over explicit TLS" → FTPS; "FTP, TLS if available" → FTPS with a note; plain FTP → FTP; implicit FTPS and other protocols are skipped with a reason. Login type "Key file" → Key, "Anonymous" → user `anonymous`, everything else → Password. Base64 passwords go to the keyring; passwords locked by FileZilla's master password aren't readable, so Ferry asks when connecting. `LocalDir` becomes the download folder. Sites Ferry already has (same protocol, host, port, user) are skipped. Imported sites have no allowed drives (the whole server) until you add some. Also `ferry-cli import-filezilla [file] [--dry-run]`.

### 9.2 Connect field

`sftp://user@host:port`, `ftps://…`, `ftp://…`. If it matches a saved site (host + user), use that site and its roots. Otherwise connect once without roots and offer **Save as site** in the title bar.

### 9.3 Host key prompt

Unknown SFTP host → modal: "First time connecting to **media.lan**. Key fingerprint SHA256:…". Buttons **Trust and connect** / **Cancel**. A changed key → error modal with both fingerprints and the line to remove from `known_hosts`; no way to continue.

### 9.4 Status

The title bar shows the site and protocol; on disconnect, the remote pane greys out with **Reconnect**. Reconnect automatically once after a dropped connection.

A **Disconnect / Reconnect** button sits in the title bar next to Site Manager: Disconnect while connected (or connecting, which cancels it), Reconnect otherwise. Disconnecting closes the browsing session only; queued downloads have their own sessions and carry on. After a Disconnect, Ferry doesn't reconnect on its own.

**Sort** (folder row, next to the item count): Name (folders first), Newest first, Oldest first (folders and files mixed, so a new download folder is at the top), Largest first (folders first). Entries without a date go last. The choice is kept in `config.toml` as `remote_sort`. Folder tiles show their date.

### Commit message

```
App: Site Manager, connect field, host key prompt
```

---

## Commit 10: Select and copy

This is the heart of the app: it must be quick with mouse alone and with keyboard alone.

### 10.1 Selecting (remote pane)

| Action | Result |
|---|---|
| Click a tile | Select only that tile |
| Ctrl+click | Add or remove it |
| Shift+click | Select the range from the last clicked tile |
| Ctrl+A | Select everything in the folder |
| Esc / click empty space | Clear the selection |
| Arrow keys | Move focus between tiles; Shift+arrows extends the selection; Space toggles |
| Double-click a folder / Enter on a folder | Open it |
| Backspace / Alt+↑ | Go up (stops at the root: `parent_within`) |
| Ctrl+1, Ctrl+2, … | Switch to root 1, 2, … |

The **selection summary** in the path row reads "1 selected · 14.6 GB", "3 selected · 42.1 GB", or "2 folders, 1 file selected" (folder sizes unknown until copied). With nothing selected it's hidden and **Copy** is disabled.

### 10.2 Copying

All of these do the same thing: queue the selection for download into **the folder open in the local pane**:

- **Copy to This computer →** button
- The round → button in the arrow strip
- **Enter** with files selected (Enter on a single folder opens it, as above), or **Ctrl+C**
- **Double-click a file**

The button's tooltip names the destination: "Copy to /mnt/storage/Media/Inbox".

**Arrow strip states:**

| State | Look |
|---|---|
| Nothing selected | `Theme.queue-bg` fill, `line` edges, grey dashed lines, outlined → button, label **SELECT FILES** (muted) |
| Selection ready | Warm fill `#1c1a17`, accent edges and dashed lines, solid accent → button, label **COPY SELECTED** (accent) |
| Copying | As "ready", with the → button showing a small spinner while the batch is checked for space and folders are expanded |

After a copy is queued: clear the remote selection, briefly highlight the new rows in the queue, and when each file finishes, refresh the local list if it's showing that folder. Don't move the user away from the remote folder they're browsing.

### 10.3 Local pane

- Click a drive card to switch drives. Double-click a folder to open it; Backspace goes up. The path bar is editable (type a path + Enter).
- The local pane is the **destination picker**. It has no copy, delete or rename actions in this version.
- Remember `last_local_dir` (config) and the last folder per site (`Site::download_dir` updates when you copy).

### 10.4 Messages

- `NotEnoughSpace` → modal: "Not enough space on Storage: needs 42.1 GB, 38.0 GB free." **OK**.
- `Exists` (when `on_exists = Ask`) → modal with **Skip**, **Replace**, **Keep both**, and a checkbox **Do this for the rest**.
- Failed rows show the error and a **Retry** button; the Failed tab collects them.

### Tests (logic in `state.rs`, no UI)

- Selection rules: click, Ctrl+click toggle, Shift range in both directions, Ctrl+A, Esc.
- `copy_selection()` builds jobs with `local_dir` = the open local folder, and is a no-op with nothing selected.
- Enter with one folder selected opens it; with files selected, copies.

### Commit message

```
App: select and copy

Click, Ctrl, Shift and keyboard selection in the remote pane with a
live selection summary. Copy button, strip button, Enter, Ctrl+C and
double-click all queue the selection into the open local folder. The
strip shows when a selection is ready. Space, overwrite and failure
messages.
```

---

## Commit 11: Error log and log reader

### 11.1 Log file (`crates/core/src/logging.rs`)

- `tracing-subscriber` with two layers: stderr (human) and a file layer via `tracing-appender` (daily rolling, non-blocking) in `~/.local/state/ferry/logs/ferry.YYYY-MM-DD.log` (tracing-appender's naming; dates are UTC) (`directories::ProjectDirs::state_dir`, falling back to `data_local_dir`). Keep 7 days; delete older files at startup.
- File format: one line per event, `2026-12-08T14:02:11.123Z  WARN ferry_core::transfer: message  key=value…` so it's readable in a text editor and parseable by the reader.
- `FERRY_LOG` sets the level for both layers (default `info`). Passwords and passphrases are never logged: secrets are wrapped in a `Redacted<String>` type whose `Debug`/`Display` print `***`.
- Every `Event::Failed` is logged at `error` with the job id, site, remote path and the full error chain.

### 11.2 Log reader (the **Log** tab)

- Reads the current day's file and tails it (poll every 500 ms on the tokio side; push new lines through `bridge.rs`). A day picker lists the retained files.
- Level filter: **Errors**, **Warnings**, **Info**, **All** (default Warnings and up). Search field filters by substring, case-insensitive.
- Rows: time (mono, muted), level badge (`danger` / amber / `info`), target, message. Virtualized `ListView`; keep at most the last 20,000 lines in the model.
- **Copy** (all visible lines; `arboard`, since Slint has no public clipboard API) and **Open log folder** (`xdg-open`) buttons.
- A failed row in the Failed tab has **Show in log**, which opens the Log tab filtered to that job id.

### Tests

- The line parser handles every level and a message containing two spaces and `=`.
- `Redacted` never prints its contents.
- Retention deletes files older than 7 days and keeps the rest (tempdir).

### Commit message

```
Error log file and in-app log reader

Daily rolling log in ~/.local/state/ferry/logs, kept for 7 days.
The Log tab tails it with level and text filters, copy, and Open
log folder. Failed transfers link to their log lines.
```

---

## Commit 12: Packaging (.deb and .rpm)

- `crates/app/Cargo.toml` gets `[package.metadata.deb]` (`cargo-deb`) and `[package.metadata.generate-rpm]` (`cargo-generate-rpm`). Both install:
  - `/usr/bin/ferry` and `/usr/bin/ferry-cli`
  - `/usr/share/applications/io.github.wolvie1975.Ferry.desktop`
  - `/usr/share/icons/hicolor/scalable/apps/io.github.wolvie1975.Ferry.svg` (an accent square icon to match the title bar)
- The app's Slint window sets the same app id so Wayland matches the window to the `.desktop` file.
- Runtime dependencies: deb `libfontconfig1, libxkbcommon0, libdbus-1-3`; rpm `fontconfig, libxkbcommon, dbus-libs`. Let `cargo-deb` fill shlib deps automatically (`$auto`) as well.
- `scripts/package.sh`: `cargo build --release`, then `cargo deb -p ferry --no-build` and `cargo generate-rpm -p crates/app`, and prints the paths under `target/debian/` and `target/generate-rpm/`.
- Install on Fedora: `sudo dnf install ./ferry-0.1.0-1.x86_64.rpm`.

### Commit message

```
Packaging: .deb and .rpm with desktop entry and icon
```

---

## Final verification

```bash
cargo build --release
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

**Read-only audit** (paste the output into your report; it should find nothing outside comments and the FTP test's own list):

```bash
rg -n "OpenFlags::(WRITE|CREATE|TRUNCATE|APPEND)|\.(remove|rename|create_dir|set_metadata|write)\(" crates/core/src/sftp.rs crates/core/src/session.rs
rg -n "\b(STOR|APPE|DELE|MKD|RMD|RNFR|RNTO)\b" crates/core/src/ftp.rs
```

**Test server:** the user's real server, entered through the Site Manager. No container. The `#[ignore]` integration tests read their target from the environment and skip if it's unset:

```bash
FERRY_TEST_HOST=media.lan FERRY_TEST_PORT=22 FERRY_TEST_USER=ferry \
FERRY_TEST_PASSWORD=… FERRY_TEST_ROOT=/media1 cargo test -- --ignored
```

They only list and download (into a temp dir); they never write to the server.

**Manual checks.** Report each as "needs checking"; don't mark it done.

1. Fresh start (move `~/.config/ferry` aside): the window opens with "Add a server to get started"; local drives show Fedora and Storage with sensible sizes, and no tmpfs/boot entries.
2. Add the test site with two roots; **Test connection** shows ✓ for both.
3. The drive switcher shows Media 1 and Media 2; Backspace at a root does nothing; typing `/etc` in the connect field's path (if offered) or any route to outside the roots is refused.
4. Select one file and press **Copy to This computer**: it appears in the queue, downloads to the open local folder, and no `.part` is left.
5. Shift-select a range, Ctrl+click one out, Enter: the right files copy. Double-click a file copies it. The strip changes between SELECT FILES and COPY SELECTED as the selection changes.
6. Copy a folder: its structure is recreated locally.
7. Cancel `big.bin` halfway, then Retry: it resumes (the log shows the start offset).
8. Copy the same file again with on_exists = Ask: the Skip / Replace / Keep both prompt appears; Keep both gives `big (1).bin`.
9. Pick a destination on a nearly full drive (or lower the free-space value in a debug build): the "Not enough space" message appears and nothing is queued.
10. Drop the network mid-download: the row fails with a retryable error, the remote pane offers Reconnect; restore it, Retry works.
11. The first SFTP connection asks to trust the host key; editing that line in `~/.config/ferry/known_hosts` to a different key makes Ferry refuse with both fingerprints.
12. A folder with 10,000 files scrolls smoothly in the tile grid.
13. Category bars fill in within a minute or so on the Storage drive and stay in `~/.cache/ferry/breakdown.json` after a restart.
14. Keyboard only: connect, switch roots (Ctrl+1/2), move through tiles, select, copy, without the mouse.

---

## Server setup (for `docs/server-setup.md`)

Make the server account read-only and limited to the two drives. This protects the server from any client using this login, not just Ferry.

```bash
# On the server
sudo useradd -m -s /usr/sbin/nologin ferry
sudo mkdir -p /srv/ferry/{media1,media2}
sudo chown root:root /srv/ferry && sudo chmod 755 /srv/ferry
```

```
# /etc/fstab
/mnt/media1  /srv/ferry/media1  none  bind,ro  0 0
/mnt/media2  /srv/ferry/media2  none  bind,ro  0 0
```

```
# /etc/ssh/sshd_config (then: sudo systemctl reload sshd)
Match User ferry
    ChrootDirectory /srv/ferry
    ForceCommand internal-sftp -R
    AllowTcpForwarding no
    X11Forwarding no
```

In Ferry, the site's roots are then `/media1` and `/media2` (paths inside the chroot). `-R` makes the SFTP session read-only and the `ro` bind mounts make the drives read-only too.

For an FTP server (vsftpd): `chroot_local_user=YES`, `local_root=/srv/ferry`, `write_enable=NO`, and FTPS with `ssl_enable=YES`, `force_local_data_ssl=YES`, `force_local_logins_ssl=YES`.

---

## Change log

| Date | Change |
|---|---|
| 2026-12-08 | Queue panel: whole-queue estimate ("12.4 GB left · done in about 5 min"): bytes left on unfinished jobs of known size ÷ current total speed |
| 2026-12-08 | After first use: Disconnect/Reconnect button; Sort by name, newest, oldest, largest (`SortOrder`, `sort_entries_by`); Host box reduces a pasted URL to the host name |
| 2026-12-08 | Site Manager: port optional; Import from FileZilla (app button + `ferry-cli import-filezilla`), new crates `roxmltree` (XML) and `base64` (FileZilla's saved passwords) |
| 2026-12-08 | Built: commits 8–10 landed as one commit (they don't compile apart); FTPS certificates are trust-on-first-use; `Command::Copy` expands folders in the engine; `Event::BatchQueued`/`Skipped`/`CopyFailed` added; FTP drops already-held bytes when `REST` is refused; `arboard` for the log Copy button; release profile strips binaries. Binaries need glibc ≥ 2.43 |
| 2026-12-08 | Review: build in this repo on `feature/ferry`, edition 2024; defined `LocalConfig`, `HostKeys`, `SessionFactory`, `ReadOutcome`, `Event::Scanning`; workers never prompt; drop `/recovery` and vfat; real server instead of a container; added Commit 11 (error log + reader) and Commit 12 (.deb + .rpm); Slint royalty-free with About attribution |
| 2026-12-08 | Brief created: Combined layout (remote left, This computer right), download-only at API/protocol/server level, allowed roots per site, local drive cards with category breakdown, select-and-copy (no drag and drop), Slint |
