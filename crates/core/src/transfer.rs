//! The transfer engine: a queue of file downloads run by a few workers, each with its own
//! connection. Downloads go to `<name>.part` and are renamed when complete.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use futures::future::BoxFuture;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

use crate::config::{OnExists, TransferConfig};
use crate::error::RemoteError;
use crate::local_names::safe_component;
use crate::remote::{EntryKind, ProgressFn, RemoteEntry};
use crate::session::Session;

pub type JobId = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: JobId,
    pub site_id: String,
    /// A file path; folders are expanded before queueing.
    pub remote: String,
    /// Destination folder on this computer.
    pub local_dir: PathBuf,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    /// Overrides `TransferConfig::on_exists` (set by `ResolveExists`).
    pub on_exists: Option<OnExists>,
}

impl Job {
    /// The remote file name.
    pub fn name(&self) -> &str {
        self.remote.rsplit('/').next().unwrap_or(&self.remote)
    }
}

pub enum Command {
    /// Copy remote files and folders into `local_dir`. Folders are expanded in the engine.
    Copy {
        site_id: String,
        items: Vec<RemoteEntry>,
        local_dir: PathBuf,
    },
    /// Queue already-expanded file jobs (ids are reassigned).
    Enqueue(Vec<Job>),
    Cancel(JobId),
    CancelAll,
    Retry(JobId),
    /// Answer to `Event::Exists`.
    ResolveExists(JobId, OnExists),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Folder expansion progress.
    Scanning {
        files: usize,
        path: String,
    },
    Queued(Job),
    Started(JobId),
    Progress {
        id: JobId,
        done: u64,
        total: Option<u64>,
        bytes_per_sec: u64,
    },
    /// Only when the effective `on_exists` is `Ask`. The job waits for `ResolveExists`.
    Exists {
        id: JobId,
        local: PathBuf,
    },
    Skipped {
        id: JobId,
        local: PathBuf,
    },
    Done {
        id: JobId,
        local: PathBuf,
    },
    Failed {
        id: JobId,
        error: String,
        retryable: bool,
    },
    Cancelled(JobId),
    /// The whole batch was refused; nothing was queued.
    NotEnoughSpace {
        needed: u64,
        free: u64,
        dir: PathBuf,
    },
    /// A `Copy` couldn't be expanded (connection, guard or listing error).
    CopyFailed {
        error: String,
    },
    /// Every job of a batch has been queued (sent after its `Queued` events).
    BatchQueued {
        count: usize,
        bytes: u64,
    },
}

/// Opens a fresh Session for a site id. Never prompts the user.
pub type SessionFactory = Arc<dyn Fn(String) -> BoxFuture<'static, Result<Session, RemoteError>> + Send + Sync>;

/// Free bytes on the filesystem holding a path. Injectable for tests.
pub type FreeSpaceFn = Arc<dyn Fn(&Path) -> std::io::Result<u64> + Send + Sync>;

/// The usual factory: look the site up in `sites` and connect with saved secrets and trusted
/// host keys only.
pub fn session_factory(
    sites: Arc<std::sync::RwLock<Vec<crate::config::Site>>>,
    secrets: crate::secrets::Secrets,
    hostkeys: crate::hostkeys::HostKeys,
) -> SessionFactory {
    Arc::new(move |site_id: String| {
        let site = sites
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|s| s.id == site_id)
            .cloned();
        let (secrets, hostkeys) = (secrets.clone(), hostkeys.clone());
        Box::pin(async move {
            let site = site.ok_or_else(|| RemoteError::Protocol(format!("unknown site {site_id}")))?;
            Session::open(site, &secrets, &hostkeys).await
        })
    })
}

pub fn system_free_space() -> FreeSpaceFn {
    Arc::new(|p: &Path| fs4::available_space(p))
}

pub fn spawn_engine(
    cfg: TransferConfig,
    sessions: SessionFactory,
) -> (mpsc::UnboundedSender<Command>, mpsc::UnboundedReceiver<Event>) {
    spawn_engine_with(cfg, sessions, system_free_space())
}

pub fn spawn_engine_with(
    cfg: TransferConfig,
    sessions: SessionFactory,
    free_space: FreeSpaceFn,
) -> (mpsc::UnboundedSender<Command>, mpsc::UnboundedReceiver<Event>) {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let shared = Arc::new(Shared {
        cfg,
        sessions,
        free_space,
        events: ev_tx,
        next_id: AtomicU64::new(1),
        state: Mutex::new(State::default()),
        notify: Notify::new(),
        shutdown: CancellationToken::new(),
    });
    for n in 0..shared.cfg.workers() {
        tokio::spawn(worker(n, shared.clone()));
    }
    tokio::spawn(async move {
        while let Some(cmd) = cmd_rx.recv().await {
            shared.command(cmd);
        }
        shared.cancel_all();
        shared.shutdown.cancel();
    });
    (cmd_tx, ev_rx)
}

#[derive(Default)]
struct State {
    queue: VecDeque<Job>,
    /// Every job seen, for Retry and ResolveExists.
    jobs: HashMap<JobId, Job>,
    running: HashMap<JobId, CancellationToken>,
    /// Cancelled while still queued.
    cancelled: HashSet<JobId>,
    /// Waiting for an answer to `Event::Exists`.
    waiting: HashSet<JobId>,
}

struct Shared {
    cfg: TransferConfig,
    sessions: SessionFactory,
    free_space: FreeSpaceFn,
    events: mpsc::UnboundedSender<Event>,
    next_id: AtomicU64,
    state: Mutex<State>,
    notify: Notify,
    shutdown: CancellationToken,
}

impl Shared {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn next_id(&self) -> JobId {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn command(self: &Arc<Self>, cmd: Command) {
        match cmd {
            Command::Copy {
                site_id,
                items,
                local_dir,
            } => {
                let me = self.clone();
                tokio::spawn(async move { me.copy(site_id, items, local_dir).await });
            }
            Command::Enqueue(mut jobs) => {
                for j in &mut jobs {
                    j.id = self.next_id();
                }
                self.enqueue_batch(jobs);
            }
            Command::Cancel(id) => self.cancel(id),
            Command::CancelAll => self.cancel_all(),
            Command::Retry(id) => {
                let job = self.state().jobs.get(&id).cloned();
                if let Some(job) = job {
                    self.push(job);
                }
            }
            Command::ResolveExists(id, choice) => {
                let job = {
                    let mut st = self.state();
                    if !st.waiting.remove(&id) {
                        return;
                    }
                    st.jobs.get_mut(&id).map(|j| {
                        j.on_exists = Some(choice);
                        j.clone()
                    })
                };
                if let Some(job) = job {
                    self.push(job);
                }
            }
        }
    }

    fn cancel(&self, id: JobId) {
        let mut st = self.state();
        if let Some(tok) = st.running.get(&id) {
            tok.cancel(); // the worker emits Cancelled
        } else if st.queue.iter().any(|j| j.id == id) || st.waiting.remove(&id) {
            st.queue.retain(|j| j.id != id);
            st.cancelled.insert(id);
            drop(st);
            self.emit(Event::Cancelled(id));
        }
    }

    fn cancel_all(&self) {
        let ids: Vec<JobId> = {
            let st = self.state();
            st.queue
                .iter()
                .map(|j| j.id)
                .chain(st.waiting.iter().copied())
                .chain(st.running.keys().copied())
                .collect()
        };
        for id in ids {
            self.cancel(id);
        }
    }

    fn push(&self, job: Job) {
        {
            let mut st = self.state();
            st.cancelled.remove(&job.id);
            st.jobs.insert(job.id, job.clone());
            st.queue.push_back(job);
        }
        self.notify.notify_one();
    }

    /// Free-space check for the whole batch, then queue it.
    fn enqueue_batch(&self, jobs: Vec<Job>) {
        let Some(first) = jobs.first() else {
            self.emit(Event::BatchQueued { count: 0, bytes: 0 });
            return;
        };
        let dir = existing_ancestor(&first.local_dir);
        let needed: u64 = jobs
            .iter()
            .map(|j| {
                let have = part_path(j)
                    .and_then(|p| std::fs::metadata(p).ok())
                    .map(|m| m.len())
                    .unwrap_or(0);
                j.size.unwrap_or(0).saturating_sub(have)
            })
            .sum();
        match (self.free_space)(&dir) {
            Ok(free) if needed > free => {
                tracing::warn!(needed, free, dir = %dir.display(), "not enough space; batch refused");
                self.emit(Event::NotEnoughSpace { needed, free, dir });
                return;
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(dir = %dir.display(), "free space unknown: {e}"),
        }
        tracing::info!(files = jobs.len(), bytes = needed, dir = %first.local_dir.display(), "batch queued");
        let count = jobs.len();
        for job in jobs {
            self.emit(Event::Queued(job.clone()));
            self.push(job);
        }
        self.emit(Event::BatchQueued { count, bytes: needed });
    }

    async fn copy(self: Arc<Self>, site_id: String, items: Vec<RemoteEntry>, local_dir: PathBuf) {
        let result = async {
            let mut jobs = Vec::new();
            let mut session = None;
            for item in &items {
                match item.kind {
                    EntryKind::File => jobs.push(Job {
                        id: self.next_id(),
                        site_id: site_id.clone(),
                        remote: item.path.clone(),
                        local_dir: local_dir.clone(),
                        size: item.size,
                        modified: item.modified,
                        on_exists: None,
                    }),
                    EntryKind::Dir => {
                        if session.is_none() {
                            session = Some((self.sessions)(site_id.clone()).await?);
                        }
                        if let Some(s) = session.as_mut() {
                            let target = local_dir.join(safe_component(&item.name)?);
                            let mut found = expand_dir(s, &item.path, &target, &|| self.next_id(), &mut |n, p| {
                                self.emit(Event::Scanning {
                                    files: n,
                                    path: p.to_string(),
                                })
                            })
                            .await?;
                            jobs.append(&mut found);
                        }
                    }
                    EntryKind::Symlink | EntryKind::Other => {
                        tracing::info!(path = %item.path, "skipping symlink or special file");
                    }
                }
            }
            if let Some(mut s) = session {
                s.close().await;
            }
            Ok::<_, RemoteError>(jobs)
        }
        .await;
        match result {
            Ok(jobs) => self.enqueue_batch(jobs),
            Err(e) => {
                tracing::error!(site = %site_id, "copy failed while scanning: {e}");
                self.emit(Event::CopyFailed { error: e.to_string() });
            }
        }
    }
}

/// Walk a remote folder through the guarded session and turn every file into a job under
/// `local_dir`, recreating the folder structure with safe names. Symlinks are skipped.
pub async fn expand_dir(
    session: &mut Session,
    remote_dir: &str,
    local_dir: &Path,
    next_id: &(dyn Fn() -> JobId + Sync),
    on_progress: &mut (dyn FnMut(usize, &str) + Send),
) -> Result<Vec<Job>, RemoteError> {
    let site_id = session.site().id.clone();
    let mut jobs = Vec::new();
    let mut stack = vec![(remote_dir.to_string(), local_dir.to_path_buf())];
    let mut last = Instant::now();
    while let Some((dir, local)) = stack.pop() {
        for e in session.list(&dir).await? {
            let name = match safe_component(&e.name) {
                Ok(n) => n,
                Err(err) => {
                    tracing::warn!(dir = %dir, "refusing remote entry: {err}");
                    continue;
                }
            };
            match e.kind {
                EntryKind::Dir => stack.push((e.path.clone(), local.join(name))),
                EntryKind::File => jobs.push(Job {
                    id: next_id(),
                    site_id: site_id.clone(),
                    remote: e.path.clone(),
                    local_dir: local.clone(),
                    size: e.size,
                    modified: e.modified,
                    on_exists: None,
                }),
                EntryKind::Symlink | EntryKind::Other => tracing::debug!(path = %e.path, "skipping link"),
            }
        }
        if last.elapsed() >= Duration::from_millis(200) {
            on_progress(jobs.len(), &dir);
            last = Instant::now();
        }
    }
    on_progress(jobs.len(), remote_dir);
    Ok(jobs)
}

fn existing_ancestor(p: &Path) -> PathBuf {
    let mut p = p.to_path_buf();
    while !p.exists() {
        if !p.pop() {
            return PathBuf::from("/");
        }
    }
    p
}

fn final_path(job: &Job) -> Result<PathBuf, RemoteError> {
    Ok(job.local_dir.join(safe_component(job.name())?))
}

fn part_path(job: &Job) -> Option<PathBuf> {
    let f = final_path(job).ok()?;
    let mut name = f.file_name()?.to_os_string();
    name.push(".part");
    Some(f.with_file_name(name))
}

/// `Name (1).ext`, `Name (2).ext`, … : the first that doesn't exist.
pub fn unique_name(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or_else(|| path.to_path_buf())
}

/// Bytes per second over the last 3 seconds.
struct Speed {
    samples: VecDeque<(Instant, u64)>,
}

impl Speed {
    fn new() -> Self {
        Self {
            samples: VecDeque::new(),
        }
    }
    fn add(&mut self, done: u64) -> u64 {
        let now = Instant::now();
        self.samples.push_back((now, done));
        while self
            .samples
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_secs(3))
        {
            self.samples.pop_front();
        }
        match (self.samples.front(), self.samples.back()) {
            (Some((t0, b0)), Some((t1, b1))) if t1 > t0 => {
                ((b1.saturating_sub(*b0)) as f64 / t1.duration_since(*t0).as_secs_f64()) as u64
            }
            _ => 0,
        }
    }
}

enum Outcome {
    Done(PathBuf),
    Skipped(PathBuf),
    Ask(PathBuf),
}

async fn worker(n: usize, shared: Arc<Shared>) {
    let mut session: Option<Session> = None;
    loop {
        let job = loop {
            let next = {
                let mut st = shared.state();
                let job = st.queue.pop_front();
                if let Some(j) = &job {
                    st.running.insert(j.id, CancellationToken::new());
                }
                job
            };
            if let Some(j) = next {
                break j;
            }
            tokio::select! {
                _ = shared.notify.notified() => {}
                _ = shared.shutdown.cancelled() => {
                    if let Some(mut s) = session.take() { s.close().await; }
                    return;
                }
            }
        };
        let cancel = shared.state().running.get(&job.id).cloned().unwrap_or_default();
        shared.emit(Event::Started(job.id));
        tracing::info!(worker = n, id = job.id, remote = %job.remote, "download started");

        let mut attempt = 0;
        let result = loop {
            let r = run_job(&shared, &mut session, &job, &cancel).await;
            match &r {
                Err(e) if e.is_retryable() && attempt == 0 && !cancel.is_cancelled() => {
                    attempt += 1;
                    tracing::warn!(id = job.id, "network error, retrying in 3 s: {e}");
                    if let Some(mut s) = session.take() {
                        s.close().await;
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                        _ = cancel.cancelled() => break Err(RemoteError::Cancelled),
                    }
                }
                _ => break r,
            }
        };
        shared.state().running.remove(&job.id);
        match result {
            Ok(Outcome::Done(local)) => {
                tracing::info!(id = job.id, local = %local.display(), "download done");
                shared.emit(Event::Done { id: job.id, local });
            }
            Ok(Outcome::Skipped(local)) => shared.emit(Event::Skipped { id: job.id, local }),
            Ok(Outcome::Ask(local)) => {
                shared.state().waiting.insert(job.id);
                shared.emit(Event::Exists { id: job.id, local });
            }
            Err(RemoteError::Cancelled) => {
                tracing::info!(id = job.id, "download cancelled; .part kept");
                shared.emit(Event::Cancelled(job.id));
            }
            Err(e) => {
                if e.is_retryable()
                    && let Some(mut s) = session.take()
                {
                    s.close().await;
                }
                tracing::error!(id = job.id, site = %job.site_id, remote = %job.remote, error = %e, "download failed");
                shared.emit(Event::Failed {
                    id: job.id,
                    error: e.to_string(),
                    retryable: e.is_retryable(),
                });
            }
        }
    }
}

async fn run_job(
    shared: &Arc<Shared>,
    session: &mut Option<Session>,
    job: &Job,
    cancel: &CancellationToken,
) -> Result<Outcome, RemoteError> {
    let local = |e| RemoteError::Local(e);
    let mut dest = final_path(job)?;
    tokio::fs::create_dir_all(&job.local_dir).await.map_err(local)?;

    if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
        match job.on_exists.unwrap_or(shared.cfg.on_exists) {
            OnExists::Ask => return Ok(Outcome::Ask(dest)),
            OnExists::Skip => return Ok(Outcome::Skipped(dest)),
            OnExists::Overwrite => {}
            OnExists::Rename => dest = unique_name(&dest),
        }
    }
    let part = {
        let mut name = dest.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        name.push(".part");
        dest.with_file_name(name)
    };

    // One session per worker, reopened when the site changes or after an error.
    if session.as_ref().is_none_or(|s| s.site().id != job.site_id) {
        if let Some(mut s) = session.take() {
            s.close().await;
        }
        *session = Some((shared.sessions)(job.site_id.clone()).await?);
    }
    let Some(s) = session.as_mut() else {
        return Err(RemoteError::Network("no session".into()));
    };

    // Resume from the .part if it's shorter than the remote file.
    let have = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    let offset = match job.size {
        Some(size) if have > 0 && have <= size => have,
        _ => 0,
    };
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(offset == 0)
        .open(&part)
        .await
        .map_err(local)?;
    if offset > 0 {
        tracing::info!(id = job.id, offset, "resuming from .part");
        file.set_len(offset).await.map_err(local)?;
        tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(offset))
            .await
            .map_err(local)?;
    }

    let mut speed = Speed::new();
    let events = shared.events.clone();
    let (id, total) = (job.id, job.size);
    let mut progress: ProgressFn = Box::new(move |done| {
        let bytes_per_sec = speed.add(done);
        let _ = events.send(Event::Progress {
            id,
            done,
            total,
            bytes_per_sec,
        });
    });
    let outcome = s.read_to(&job.remote, offset, &mut file, &mut progress, cancel).await?;
    if offset > 0 && outcome.started_at == 0 {
        tracing::warn!(
            id = job.id,
            offset,
            "server could not resume; skipped the bytes we already had"
        );
    }

    file.flush().await.map_err(local)?;
    file.sync_all().await.map_err(local)?;
    drop(file);
    if shared.cfg.keep_mtime
        && let Some(m) = job.modified
    {
        let set = std::fs::File::options()
            .write(true)
            .open(&part)
            .and_then(|f| f.set_times(std::fs::FileTimes::new().set_modified(m)));
        if let Err(e) = set {
            tracing::debug!("could not set mtime: {e}");
        }
    }
    tokio::fs::rename(&part, &dest).await.map_err(local)?;
    Ok(Outcome::Done(dest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{ReadOutcome, RemoteFs, Sink, Usage};
    use crate::session::tests::site;

    /// Serves files and folders from memory and records the offsets it was asked for.
    #[derive(Clone)]
    struct MemFs {
        files: Arc<HashMap<String, Vec<u8>>>,
        dirs: Arc<HashMap<String, Vec<RemoteEntry>>>,
        offsets: Arc<Mutex<Vec<u64>>>,
        chunk_delay: Duration,
    }

    #[async_trait::async_trait]
    impl RemoteFs for MemFs {
        async fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, RemoteError> {
            self.dirs.get(dir).cloned().ok_or(RemoteError::NotFound(dir.into()))
        }
        async fn stat(&mut self, p: &str) -> Result<RemoteEntry, RemoteError> {
            Err(RemoteError::NotFound(p.into()))
        }
        async fn canonicalize(&mut self, _: &str) -> Result<Option<String>, RemoteError> {
            Ok(None)
        }
        async fn read_to(
            &mut self,
            path: &str,
            offset: u64,
            sink: Sink<'_>,
            progress: &mut ProgressFn,
            cancel: &CancellationToken,
        ) -> Result<ReadOutcome, RemoteError> {
            self.offsets.lock().unwrap().push(offset);
            let data = self.files.get(path).ok_or(RemoteError::NotFound(path.into()))?;
            let mut done = offset;
            for chunk in data[offset as usize..].chunks(1024) {
                if cancel.is_cancelled() {
                    return Err(RemoteError::Cancelled);
                }
                sink.write_all(chunk).await.map_err(RemoteError::Local)?;
                sink.flush().await.map_err(RemoteError::Local)?;
                done += chunk.len() as u64;
                progress(done);
                if !self.chunk_delay.is_zero() {
                    tokio::time::sleep(self.chunk_delay).await;
                }
            }
            Ok(ReadOutcome {
                started_at: offset,
                bytes: done - offset,
            })
        }
        async fn usage(&mut self, _: &str) -> Result<Option<Usage>, RemoteError> {
            Ok(None)
        }
        async fn close(&mut self) {}
    }

    fn file(path: &str, size: u64) -> RemoteEntry {
        RemoteEntry {
            name: path.rsplit('/').next().unwrap().into(),
            path: path.into(),
            kind: EntryKind::File,
            size: Some(size),
            modified: None,
        }
    }

    fn dir(path: &str) -> RemoteEntry {
        RemoteEntry {
            kind: EntryKind::Dir,
            size: None,
            ..file(path, 0)
        }
    }

    fn bytes(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    struct Rig {
        fs: MemFs,
        tx: mpsc::UnboundedSender<Command>,
        rx: mpsc::UnboundedReceiver<Event>,
        dir: tempfile::TempDir,
    }

    fn rig(
        files: Vec<(&str, Vec<u8>)>,
        dirs: Vec<(&str, Vec<RemoteEntry>)>,
        delay_ms: u64,
        free: u64,
        on_exists: OnExists,
    ) -> Rig {
        let fs = MemFs {
            files: Arc::new(files.into_iter().map(|(k, v)| (k.to_string(), v)).collect()),
            dirs: Arc::new(dirs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()),
            offsets: Arc::default(),
            chunk_delay: Duration::from_millis(delay_ms),
        };
        let f2 = fs.clone();
        let factory: SessionFactory = Arc::new(move |_id| {
            let fs = f2.clone();
            Box::pin(async move { Ok(Session::with_fs(site(&["/m"]), Box::new(fs))) })
        });
        let cfg = TransferConfig {
            workers: 1,
            on_exists,
            keep_mtime: true,
        };
        let (tx, rx) = spawn_engine_with(cfg, factory, Arc::new(move |_| Ok(free)));
        Rig {
            fs,
            tx,
            rx,
            dir: tempfile::tempdir().unwrap(),
        }
    }

    impl Rig {
        fn copy(&self, items: Vec<RemoteEntry>) {
            self.tx
                .send(Command::Copy {
                    site_id: "t".into(),
                    items,
                    local_dir: self.dir.path().into(),
                })
                .unwrap();
        }
        /// Next event that isn't progress/scanning noise.
        async fn next(&mut self) -> Event {
            loop {
                let e = tokio::time::timeout(Duration::from_secs(10), self.rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                if !matches!(
                    e,
                    Event::Progress { .. } | Event::Scanning { .. } | Event::Started(_) | Event::BatchQueued { .. }
                ) {
                    return e;
                }
            }
        }
        async fn until(&mut self, f: impl Fn(&Event) -> bool) -> Event {
            loop {
                let e = tokio::time::timeout(Duration::from_secs(10), self.rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                if f(&e) {
                    return e;
                }
            }
        }
    }

    #[tokio::test]
    async fn full_download_and_no_part_left() {
        let data = bytes(10_000);
        let mut r = rig(vec![("/m/a.mkv", data.clone())], vec![], 0, u64::MAX, OnExists::Ask);
        r.copy(vec![file("/m/a.mkv", 10_000)]);
        assert!(matches!(r.next().await, Event::Queued(_)));
        let Event::Done { local, .. } = r.next().await else {
            panic!()
        };
        assert_eq!(std::fs::read(&local).unwrap(), data);
        assert!(!r.dir.path().join("a.mkv.part").exists());
    }

    #[tokio::test]
    async fn cancel_keeps_part_and_retry_resumes() {
        let data = bytes(200 * 1024);
        let mut r = rig(vec![("/m/big.bin", data.clone())], vec![], 2, u64::MAX, OnExists::Ask);
        r.copy(vec![file("/m/big.bin", data.len() as u64)]);
        let Event::Queued(job) = r.next().await else { panic!() };
        r.until(|e| matches!(e, Event::Progress { done, .. } if *done > 10 * 1024))
            .await;
        r.tx.send(Command::Cancel(job.id)).unwrap();
        assert_eq!(r.next().await, Event::Cancelled(job.id));
        let part = r.dir.path().join("big.bin.part");
        let have = std::fs::metadata(&part).unwrap().len();
        assert!(have > 0 && have < data.len() as u64);

        r.tx.send(Command::Retry(job.id)).unwrap();
        let Event::Done { local, .. } = r.next().await else {
            panic!()
        };
        assert_eq!(std::fs::read(&local).unwrap(), data);
        let offsets = r.fs.offsets.lock().unwrap().clone();
        assert_eq!(offsets.len(), 2);
        assert_eq!(offsets[0], 0);
        assert!(offsets[1] >= have, "resumed at {} with {have} on disk", offsets[1]);
    }

    #[tokio::test]
    async fn not_enough_space_queues_nothing() {
        let mut r = rig(
            vec![("/m/a", bytes(10)), ("/m/b", bytes(10))],
            vec![],
            0,
            15,
            OnExists::Ask,
        );
        r.copy(vec![file("/m/a", 10), file("/m/b", 10)]);
        assert!(matches!(
            r.next().await,
            Event::NotEnoughSpace {
                needed: 20,
                free: 15,
                ..
            }
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(200), r.rx.recv())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn on_exists_rename_and_ask() {
        let mut r = rig(vec![("/m/x.mkv", bytes(100))], vec![], 0, u64::MAX, OnExists::Rename);
        std::fs::write(r.dir.path().join("x.mkv"), b"old").unwrap();
        r.copy(vec![file("/m/x.mkv", 100)]);
        r.next().await;
        let Event::Done { local, .. } = r.next().await else {
            panic!()
        };
        assert_eq!(local, r.dir.path().join("x (1).mkv"));

        let mut r = rig(vec![("/m/x.mkv", bytes(100))], vec![], 0, u64::MAX, OnExists::Ask);
        std::fs::write(r.dir.path().join("x.mkv"), b"old").unwrap();
        r.copy(vec![file("/m/x.mkv", 100)]);
        let Event::Queued(job) = r.next().await else { panic!() };
        assert!(matches!(r.next().await, Event::Exists { id, .. } if id == job.id));
        r.tx.send(Command::ResolveExists(job.id, OnExists::Overwrite)).unwrap();
        let Event::Done { local, .. } = r.next().await else {
            panic!()
        };
        assert_eq!(std::fs::read(local).unwrap(), bytes(100));
    }

    #[tokio::test]
    async fn folder_expands_with_nested_paths_and_refuses_dotdot() {
        let mut evil = file("/m/Col/..", 1);
        evil.name = "..".into();
        let dirs = vec![
            ("/m/Col", vec![dir("/m/Col/Sub"), file("/m/Col/a.mkv", 3), evil]),
            ("/m/Col/Sub", vec![file("/m/Col/Sub/b.mkv", 4)]),
        ];
        let files = vec![("/m/Col/a.mkv", bytes(3)), ("/m/Col/Sub/b.mkv", bytes(4))];
        let mut r = rig(files, dirs, 0, u64::MAX, OnExists::Ask);
        r.copy(vec![dir("/m/Col")]);
        let mut queued = vec![];
        let mut done = vec![];
        while done.len() < 2 {
            match r.next().await {
                Event::Queued(j) => queued.push(j),
                Event::Done { local, .. } => done.push(local),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(queued.len(), 2);
        assert!(r.dir.path().join("Col/a.mkv").exists());
        assert!(r.dir.path().join("Col/Sub/b.mkv").exists());
    }

    #[test]
    fn unique_names() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.mkv");
        std::fs::write(&p, b"").unwrap();
        assert_eq!(unique_name(&p), d.path().join("x (1).mkv"));
        std::fs::write(d.path().join("x (1).mkv"), b"").unwrap();
        assert_eq!(unique_name(&p), d.path().join("x (2).mkv"));
    }
}
