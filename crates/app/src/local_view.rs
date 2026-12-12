//! "This computer": drive cards and the local folder, which is where copies go.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use ferry_core::drives::{Breakdown, LocalDrive, local_drives, scan_breakdown};
use slint::{ComponentHandle, Model};

use crate::app::{App, LocalEntry};
use crate::bridge::{rt, spawn, ui};
use crate::format;
use crate::{DriveCard, Local, LocalRow};

/// Rescan a drive's breakdown after downloads at most this often.
const RESCAN_DEBOUNCE: Duration = Duration::from_secs(600);

pub fn wire(app: &Rc<App>) {
    let l = app.ui.global::<Local>();
    let a = app.clone();
    l.on_drive_clicked(move |i| {
        let target = {
            let st = a.state.borrow();
            st.drives.get(i as usize).map(|d| {
                // The last folder used on that drive, else its mount point.
                if d.contains(&st.local_dir) && st.local_dir != d.mount {
                    d.mount.clone()
                } else {
                    st.config
                        .last_local_dir
                        .clone()
                        .filter(|p| d.contains(p) && p.is_dir())
                        .unwrap_or_else(|| d.mount.clone())
                }
            })
        };
        if let Some(t) = target {
            a.open_local(t);
        }
    });
    let a = app.clone();
    l.on_row_clicked(move |i| {
        a.st().local_sel = Some(i as usize);
        a.render_local_selection();
    });
    let a = app.clone();
    l.on_row_double(move |i| {
        let e = a.state.borrow().local_entries.get(i as usize).cloned();
        if let Some(e) = e.filter(|e| e.is_dir) {
            a.open_local(e.path);
        }
    });
    let a = app.clone();
    l.on_path_entered(move |p| {
        let p = expand_home(p.trim());
        if p.is_dir() {
            a.open_local(p);
        } else {
            a.ui.global::<Local>()
                .set_message(format!("{} is not a folder", p.display()).into());
        }
    });
    let a = app.clone();
    l.on_up(move || {
        let parent = a.state.borrow().local_dir.parent().map(Path::to_path_buf);
        if let Some(p) = parent {
            a.open_local(p);
        }
    });
}

fn expand_home(p: &str) -> PathBuf {
    match (p.strip_prefix("~"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest.trim_start_matches('/')),
        _ => PathBuf::from(p),
    }
}

impl App {
    pub fn refresh_drives(self: &Rc<Self>) {
        let pinned = self.state.borrow().config.local.drives.clone();
        spawn(
            async move {
                tokio::task::spawn_blocking(move || local_drives(&pinned))
                    .await
                    .unwrap_or_default()
            },
            |app, drives| {
                app.st().drives = drives;
                app.render_drives();
                app.scan_stale();
            },
        );
    }

    /// Start background scans for drives without a fresh cached breakdown.
    fn scan_stale(self: &Rc<Self>) {
        let now = SystemTime::now();
        let stale: Vec<LocalDrive> = {
            let st = self.state.borrow();
            st.drives
                .iter()
                .filter(|d| st.breakdowns.entries.get(&d.mount).is_none_or(|b| b.is_stale(now)))
                .filter(|d| !st.scanning.contains(&d.mount))
                .cloned()
                .collect()
        };
        for d in stale {
            self.start_scan(d);
        }
    }

    fn start_scan(self: &Rc<Self>, drive: LocalDrive) {
        self.st().scanning.insert(drive.mount.clone());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(PathBuf, Breakdown, bool)>();
        scan_breakdown(&drive, tx);
        rt().spawn(async move {
            while let Some((mount, b, finished)) = rx.recv().await {
                ui(move |app| {
                    {
                        let mut st = app.st();
                        st.breakdowns.entries.insert(mount.clone(), b);
                        if finished {
                            st.scanning.remove(&mount);
                            st.breakdowns.save();
                        }
                    }
                    app.render_drives();
                });
            }
        });
    }

    /// After a download finishes on a drive: rescan, at most once per 10 minutes.
    pub fn downloaded_to(self: &Rc<Self>, dir: &Path) {
        let drive = self
            .state
            .borrow()
            .drives
            .iter()
            .filter(|d| d.contains(dir))
            .max_by_key(|d| d.mount.as_os_str().len())
            .cloned();
        let Some(drive) = drive else { return };
        let due = {
            let st = self.state.borrow();
            !st.scanning.contains(&drive.mount)
                && st
                    .last_rescan
                    .get(&drive.mount)
                    .is_none_or(|t| t.elapsed() >= RESCAN_DEBOUNCE)
        };
        if due {
            self.st().last_rescan.insert(drive.mount.clone(), Instant::now());
            // Refresh free space too.
            self.refresh_drives_quiet();
            self.start_scan(drive);
        }
    }

    fn refresh_drives_quiet(self: &Rc<Self>) {
        let pinned = self.state.borrow().config.local.drives.clone();
        spawn(
            async move {
                tokio::task::spawn_blocking(move || local_drives(&pinned))
                    .await
                    .unwrap_or_default()
            },
            |app, drives| {
                app.st().drives = drives;
                app.render_drives();
            },
        );
    }

    pub fn render_drives(&self) {
        let st = self.state.borrow();
        let current = st
            .drives
            .iter()
            .filter(|d| d.contains(&st.local_dir))
            .max_by_key(|d| d.mount.as_os_str().len())
            .map(|d| d.mount.clone());
        let cards: Vec<DriveCard> = st
            .drives
            .iter()
            .map(|d| {
                let used = d.used() as f32 / d.total.max(1) as f32;
                let frac = |b: u64| b as f32 / d.total.max(1) as f32;
                let b = st.breakdowns.entries.get(&d.mount);
                DriveCard {
                    label: d.label.clone().into(),
                    mount: d.mount.display().to_string().into(),
                    device: d.device.clone().into(),
                    free: format::size(d.free).into(),
                    total: format::size(d.total).into(),
                    used,
                    arc: format::ring_arc(used).into(),
                    video: b.map(|b| frac(b.video)).unwrap_or(0.0),
                    images: b.map(|b| frac(b.images)).unwrap_or(0.0),
                    docs: b.map(|b| frac(b.docs)).unwrap_or(0.0),
                    other: b.map(|b| frac(b.other)).unwrap_or(used),
                    scanned: b.is_some(),
                    meta: d.meta().into(),
                    selected: current.as_ref() == Some(&d.mount),
                }
            })
            .collect();
        self.m.drives.set_vec(cards);
        let free: u64 = st.drives.iter().map(|d| d.free).sum();
        let n = st.drives.len();
        self.ui.global::<Local>().set_summary(
            format!(
                "{n} drive{} · {} free",
                if n == 1 { "" } else { "s" },
                format::size1(free)
            )
            .into(),
        );
    }

    /// Show a local folder (the copy destination).
    pub fn open_local(self: &Rc<Self>, dir: PathBuf) {
        let d = dir.clone();
        spawn(
            async move {
                tokio::task::spawn_blocking(move || read_local(&d))
                    .await
                    .unwrap_or_else(|e| Err(std::io::Error::other(e)))
            },
            move |app, result| match result {
                Ok(entries) => {
                    {
                        let mut st = app.st();
                        st.local_dir = dir.clone();
                        st.local_entries = entries;
                        st.local_sel = None;
                        if st.config.last_local_dir.as_ref() != Some(&dir) {
                            st.config.last_local_dir = Some(dir.clone());
                        }
                    }
                    app.save_config();
                    let l = app.ui.global::<Local>();
                    l.set_path(dir.display().to_string().into());
                    l.set_message("".into());
                    app.render_local_rows();
                    app.render_drives();
                    app.render_selection();
                }
                Err(e) => {
                    tracing::warn!(dir = %dir.display(), "can't open local folder: {e}");
                    app.ui
                        .global::<Local>()
                        .set_message(format!("Can't open {}: {e}", dir.display()).into());
                }
            },
        );
    }

    /// Refresh the local list if it's showing `dir`.
    pub fn refresh_local_if(self: &Rc<Self>, dir: &Path) {
        let showing = self.state.borrow().local_dir.clone();
        if showing == dir {
            self.open_local(showing);
        }
    }

    pub fn render_local_rows(&self) {
        let st = self.state.borrow();
        let rows: Vec<LocalRow> = st
            .local_entries
            .iter()
            .enumerate()
            .map(|(i, e)| LocalRow {
                name: e.name.clone().into(),
                size: if e.is_dir {
                    "—".into()
                } else {
                    e.size.map(format::size).unwrap_or_default().into()
                },
                modified: if e.name == ".." {
                    "".into()
                } else {
                    format::date_time(e.modified).into()
                },
                is_dir: e.is_dir,
                is_up: e.name == "..",
                selected: st.local_sel == Some(i),
            })
            .collect();
        self.m.local_rows.set_vec(rows);
    }

    /// Update rows' `selected` flags in place so `ListView` items aren't rebuilt on click.
    pub fn render_local_selection(&self) {
        let sel = self.state.borrow().local_sel;
        for i in 0..self.m.local_rows.row_count() {
            if let Some(mut r) = self.m.local_rows.row_data(i) {
                let is_sel = sel == Some(i);
                if r.selected != is_sel {
                    r.selected = is_sel;
                    self.m.local_rows.set_row_data(i, r);
                }
            }
        }
    }
}

/// List a local folder: ".." first (if any), folders, then files; hidden entries skipped.
fn read_local(dir: &Path) -> std::io::Result<Vec<LocalEntry>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let Ok(e) = e else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let meta = std::fs::metadata(e.path()).ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        out.push(LocalEntry {
            name,
            path: e.path(),
            is_dir,
            size: meta.as_ref().filter(|m| m.is_file()).map(|m| m.len()),
            modified: meta.and_then(|m| m.modified().ok()),
        });
    }
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    if let Some(parent) = dir.parent() {
        out.insert(
            0,
            LocalEntry {
                name: "..".into(),
                path: parent.to_path_buf(),
                is_dir: true,
                size: None,
                modified: None,
            },
        );
    }
    Ok(out)
}
