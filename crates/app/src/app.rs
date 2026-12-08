//! The application: UI handle, state on the UI thread, and the core pieces it drives.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use ferry_core::drives::{BreakdownCache, LocalDrive};
use ferry_core::transfer::{Command, JobId};
use ferry_core::{Config, HostKeys, OnExists, RemoteEntry, Secrets, Session, Site, Usage};
use slint::{ComponentHandle, ModelRc, VecModel};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::Selection;
use crate::{AppWindow, Crumb, DriveCard, LocalRow, LogLine, PickerDir, QueueRow, RootEdit, RootTab, SiteItem, Tile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    NoSites = 0,
    NotConnected = 1,
    Connecting = 2,
    Connected = 3,
    Disconnected = 4,
}

/// A local folder entry.
#[derive(Debug, Clone)]
pub struct LocalEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<std::time::SystemTime>,
}

/// What a queue row knows about its job.
#[derive(Debug, Clone)]
pub struct JobInfo {
    pub route: String,
    pub done: u64,
    pub speed: u64,
    pub running: bool,
    /// File size, when the server gave one.
    pub size: Option<u64>,
    /// Done, failed or cancelled: no longer counts toward the time left.
    pub finished: bool,
}

#[derive(Default)]
pub struct SiteForm {
    /// The site being edited (None = new).
    pub editing: Option<String>,
    pub roots: Vec<(String, String)>,
    /// Remote folder picker: the root row it fills, and its unrestricted session.
    pub picker_for: Option<usize>,
    pub picker_session: Option<Arc<tokio::sync::Mutex<Session>>>,
    pub picker_path: String,
}

/// Something waiting on the user.
pub enum Pending {
    /// Trust this pin, then run the action again.
    HostKey {
        host: String,
        port: u16,
        pin: String,
        then: Retry,
    },
    /// Password for this site, then connect.
    Password {
        site: Site,
    },
    None,
}

#[derive(Clone)]
pub enum Retry {
    Connect(Site),
    Test,
}

pub struct AppState {
    pub config: Config,
    pub site: Option<Site>,
    pub adhoc: bool,
    pub status: Status,
    pub auto_reconnected: bool,
    /// The user pressed Disconnect: don't reconnect on our own.
    pub user_disconnected: bool,
    /// Bumped by each connect and by Disconnect, so a stale connect result is ignored.
    pub connect_gen: u64,
    /// Index into the site's roots (0 when the site has none).
    pub root: usize,
    pub cwd: String,
    pub entries: Vec<RemoteEntry>,
    pub sel: Selection,
    pub list_gen: u64,
    pub last_dir: HashMap<String, String>,
    pub usage: HashMap<String, Usage>,

    pub local_dir: PathBuf,
    pub local_entries: Vec<LocalEntry>,
    pub local_sel: Option<usize>,
    pub drives: Vec<LocalDrive>,
    pub breakdowns: BreakdownCache,
    pub scanning: std::collections::HashSet<PathBuf>,
    pub last_rescan: HashMap<PathBuf, std::time::Instant>,

    pub jobs: HashMap<JobId, JobInfo>,
    pub exists_queue: std::collections::VecDeque<(JobId, PathBuf)>,
    pub exists_rest: Option<OnExists>,

    pub pending: Pending,
    pub form: SiteForm,
}

pub struct Models {
    pub tiles: Rc<VecModel<Tile>>,
    pub roots: Rc<VecModel<RootTab>>,
    pub crumbs: Rc<VecModel<Crumb>>,
    pub drives: Rc<VecModel<DriveCard>>,
    pub local_rows: Rc<VecModel<LocalRow>>,
    pub queue: Rc<VecModel<QueueRow>>,
    pub done: Rc<VecModel<QueueRow>>,
    pub failed: Rc<VecModel<QueueRow>>,
    pub log: Rc<VecModel<LogLine>>,
    pub sites: Rc<VecModel<SiteItem>>,
    pub root_edits: Rc<VecModel<RootEdit>>,
    pub picker: Rc<VecModel<PickerDir>>,
}

pub struct App {
    pub ui: AppWindow,
    pub state: RefCell<AppState>,
    pub m: Models,
    pub engine: UnboundedSender<Command>,
    /// Sites the transfer workers can connect to (saved ones plus an unsaved connect-field site).
    pub sites: Arc<RwLock<Vec<Site>>>,
    pub secrets: Secrets,
    pub hostkeys: HostKeys,
    /// The browsing connection. Transfer workers have their own.
    pub browse: Arc<tokio::sync::Mutex<Option<Session>>>,
    pub workers: usize,
    pub log: RefCell<crate::log_view::LogState>,
}

fn model<T: Clone + 'static>() -> Rc<VecModel<T>> {
    Rc::new(VecModel::default())
}

impl Models {
    pub fn new() -> Self {
        Self {
            tiles: model(),
            roots: model(),
            crumbs: model(),
            drives: model(),
            local_rows: model(),
            queue: model(),
            done: model(),
            failed: model(),
            log: model(),
            sites: model(),
            root_edits: model(),
            picker: model(),
        }
    }

    /// Hand every model to the UI once; after this, Rust updates them in place.
    pub fn attach(&self, ui: &AppWindow) {
        use crate::{Local, Log, Queue, Remote, Sites};
        let r = ui.global::<Remote>();
        r.set_tiles(ModelRc::from(self.tiles.clone()));
        r.set_roots(ModelRc::from(self.roots.clone()));
        r.set_crumbs(ModelRc::from(self.crumbs.clone()));
        let l = ui.global::<Local>();
        l.set_drives(ModelRc::from(self.drives.clone()));
        l.set_rows(ModelRc::from(self.local_rows.clone()));
        let q = ui.global::<Queue>();
        q.set_queue(ModelRc::from(self.queue.clone()));
        q.set_done(ModelRc::from(self.done.clone()));
        q.set_failed(ModelRc::from(self.failed.clone()));
        ui.global::<Log>().set_lines(ModelRc::from(self.log.clone()));
        let s = ui.global::<Sites>();
        s.set_sites(ModelRc::from(self.sites.clone()));
        s.set_roots(ModelRc::from(self.root_edits.clone()));
        s.set_picker_dirs(ModelRc::from(self.picker.clone()));
    }
}

impl App {
    pub fn st(&self) -> std::cell::RefMut<'_, AppState> {
        self.state.borrow_mut()
    }

    /// Save the config, logging (not failing) on error.
    pub fn save_config(&self) {
        let cfg = self.state.borrow().config.clone();
        if let Err(e) = cfg.save() {
            tracing::error!("could not save config: {e}");
        }
        *self.sites.write().unwrap_or_else(|p| p.into_inner()) = self.all_sites();
    }

    /// Saved sites plus the unsaved connect-field site, for the transfer workers.
    pub fn all_sites(&self) -> Vec<Site> {
        let st = self.state.borrow();
        let mut v = st.config.sites.clone();
        if st.adhoc
            && let Some(s) = &st.site
        {
            v.push(s.clone());
        }
        v
    }

    pub fn message(&self, title: &str, body: &str, detail: &str) {
        let d = self.ui.global::<crate::Dialogs>();
        d.set_title(title.into());
        d.set_body(body.into());
        d.set_detail(detail.into());
        d.set_open(4);
    }
}
