//! The remote pane: connecting, listing, navigation and selection.

use std::rc::Rc;

use ferry_core::guard::{parent_within, root_of};
use ferry_core::remote::sort_entries_by;
use ferry_core::{RemoteError, Root, Session, Site, SortOrder};
use slint::{ComponentHandle, Model};

use crate::app::{App, Pending, Retry, Status};
use crate::bridge::spawn;
use crate::format;
use crate::state::{EnterAction, enter_action, summary};
use crate::{Crumb, Dialogs, Remote, RootTab, Tile};

const VIDEO_EXT: &[&str] = &["mkv", "mp4", "m4v", "avi", "mov", "webm", "ts", "wmv"];

/// The roots to show: the site's, or "/" for a site without roots.
pub fn roots_of(site: &Site) -> Vec<Root> {
    if site.roots.is_empty() {
        vec![Root {
            label: site.host.clone(),
            path: "/".into(),
        }]
    } else {
        site.roots.clone()
    }
}

pub fn wire(app: &Rc<App>) {
    let r = app.ui.global::<Remote>();
    let a = app.clone();
    r.on_root_clicked(move |i| a.open_root(i as usize));
    let a = app.clone();
    r.on_crumb_clicked(move |i| a.crumb(i as usize));
    let a = app.clone();
    r.on_tile_pointer(move |i, ctrl, shift| {
        let i = i as usize;
        {
            let mut st = a.st();
            match (ctrl, shift) {
                (_, true) => st.sel.shift_click(i, ctrl),
                (true, false) => st.sel.ctrl_click(i),
                _ => st.sel.click(i),
            }
        }
        a.render_selection();
    });
    let a = app.clone();
    r.on_tile_double(move |i| {
        let entry = a.state.borrow().entries.get(i as usize).cloned();
        match entry {
            Some(e) if e.is_dir() => a.open_dir(e.path),
            Some(_) => {
                a.st().sel.click(i as usize);
                a.copy_selection();
            }
            None => {}
        }
    });
    let a = app.clone();
    r.on_clear_selection(move || {
        a.st().sel.clear();
        a.render_selection();
    });
    let a = app.clone();
    r.on_key(move |text, ctrl, shift, alt| a.key(&text, ctrl, shift, alt));
    let a = app.clone();
    r.on_copy(move || a.copy_selection());
    let a = app.clone();
    r.on_add_site(move || a.open_site_manager(None));
    let a = app.clone();
    r.on_reconnect(move || {
        let site = a.state.borrow().site.clone();
        if let Some(s) = site {
            a.connect_site(s);
        }
    });
    let a = app.clone();
    r.on_disconnect(move || a.disconnect());
    let sort = app.state.borrow().config.remote_sort;
    r.set_sort(SortOrder::ALL.iter().position(|o| *o == sort).unwrap_or(0) as i32);
    let a = app.clone();
    r.on_sort_changed(move |i| a.set_sort(SortOrder::ALL.get(i as usize).copied().unwrap_or_default()));
}

impl App {
    pub fn set_status(&self, status: Status, message: &str) {
        self.st().status = status;
        let r = self.ui.global::<Remote>();
        r.set_status(status as i32);
        r.set_message(message.into());
        if status != Status::Connected {
            r.set_strip_state(0);
            r.set_can_copy(false);
        }
    }

    /// Close the browsing session. Downloads in the queue have their own sessions and carry on.
    pub fn disconnect(self: &Rc<Self>) {
        let name = {
            let mut st = self.st();
            st.connect_gen += 1; // a connect still in progress is dropped
            st.list_gen += 1; // and so is a listing
            st.user_disconnected = true;
            st.sel.clear();
            st.site.as_ref().map(|s| s.id.clone()).unwrap_or_default()
        };
        tracing::info!(site = %name, "disconnected by the user");
        self.ui.global::<Remote>().set_loading(false);
        self.set_status(
            Status::Disconnected,
            "You disconnected. Downloads in the queue carry on.",
        );
        let browse = self.browse.clone();
        spawn(
            async move {
                if let Some(mut s) = browse.lock().await.take() {
                    s.close().await;
                }
            },
            |_, _| {},
        );
    }

    /// Change the folder order, keep it for next time, and redraw.
    fn set_sort(self: &Rc<Self>, order: SortOrder) {
        {
            let mut st = self.st();
            if st.config.remote_sort == order {
                return;
            }
            st.config.remote_sort = order;
            sort_entries_by(&mut st.entries, order);
            st.sel.clear();
        }
        self.save_config();
        self.render_listing();
    }

    /// Connect the browsing session to `site`. Unknown host keys and missing passwords ask the user.
    pub fn connect_site(self: &Rc<Self>, site: Site) {
        tracing::info!(site = %site.id, host = %site.host, "connecting");
        let generation = {
            let mut st = self.st();
            st.connect_gen += 1;
            st.user_disconnected = false;
            st.connect_gen
        };
        {
            let mut st = self.st();
            if st.site.as_ref().map(|s| &s.id) != Some(&site.id) {
                st.last_dir.clear();
                st.usage.clear();
                st.root = 0;
            }
            st.site = Some(site.clone());
            st.entries.clear();
            st.sel.clear();
        }
        self.m.tiles.set_vec(Vec::new());
        let r = self.ui.global::<Remote>();
        r.set_site_name(site.name.to_uppercase().into());
        r.set_insecure(site.protocol.insecure());
        r.set_show_usage(site.protocol == ferry_core::Protocol::Sftp);
        self.ui
            .global::<crate::Shell>()
            .set_title_site(format!("{} ({})", site.name, site.protocol.label()).into());
        self.ui
            .global::<crate::Shell>()
            .set_connect_text(format!("{}://{}@{}:{}", site.protocol.scheme(), site.user, site.host, site.port).into());
        self.render_roots();
        self.set_status(
            Status::Connecting,
            &format!("{}@{}:{}", site.user, site.host, site.port),
        );

        let (secrets, hostkeys, browse) = (self.secrets.clone(), self.hostkeys.clone(), self.browse.clone());
        let s2 = site.clone();
        spawn(
            async move {
                if let Some(mut old) = browse.lock().await.take() {
                    old.close().await;
                }
                let session = Session::open(s2, &secrets, &hostkeys).await?;
                *browse.lock().await = Some(session);
                Ok::<_, RemoteError>(())
            },
            move |app, result| match result {
                _ if app.state.borrow().connect_gen != generation => {} // disconnected meanwhile
                Ok(()) => {
                    app.set_status(Status::Connected, "");
                    let (root, dir) = {
                        let st = app.state.borrow();
                        let roots = roots_of(&site);
                        let root = st.root.min(roots.len() - 1);
                        (root, st.cwd.clone())
                    };
                    // After a reconnect, stay in the same folder.
                    let roots = roots_of(&site);
                    if root_of(&roots, &dir).is_some() && app.state.borrow().auto_reconnected {
                        app.open_dir(dir);
                    } else {
                        app.open_root(root);
                    }
                    app.fetch_usage();
                }
                Err(e) => app.connect_failed(site, e),
            },
        );
    }

    fn connect_failed(self: &Rc<Self>, site: Site, e: RemoteError) {
        match e {
            RemoteError::HostKeyUnknown {
                host,
                port,
                fingerprint,
                pin,
            } => {
                self.st().pending = Pending::HostKey {
                    host: host.clone(),
                    port,
                    pin,
                    then: Retry::Connect(site),
                };
                let d = self.ui.global::<Dialogs>();
                d.set_title(format!("First time connecting to {host}").into());
                d.set_body("Check that this fingerprint matches the server's before you trust it.".into());
                d.set_detail(fingerprint.into());
                d.set_open(1);
                self.set_status(Status::NotConnected, "Waiting for you to trust the server.");
            }
            RemoteError::HostKeyChanged {
                host,
                old,
                new,
                line,
                file,
                ..
            } => {
                tracing::error!(%host, "host key changed");
                let d = self.ui.global::<Dialogs>();
                d.set_title(format!("{host}'s key has changed").into());
                d.set_body(
                    "Ferry won't connect: someone may be intercepting the connection. If the server was \
                     reinstalled, remove the old line and connect again."
                        .into(),
                );
                d.set_detail(format!("Saved:   {old}\nOffered: {new}\n\nRemove line {line} of {file}").into());
                d.set_open(2);
                self.set_status(Status::NotConnected, "The server's key has changed.");
            }
            RemoteError::MissingSecret(what) => {
                self.st().pending = Pending::Password { site: site.clone() };
                let d = self.ui.global::<Dialogs>();
                d.set_title(format!("{} for {}@{}", capitalize(what), site.user, site.host).into());
                d.set_body("".into());
                d.set_check(!self.state.borrow().adhoc);
                d.set_open(3);
                self.set_status(Status::NotConnected, &format!("Needs a {what}."));
            }
            other => {
                tracing::error!(site = %site.id, "connect failed: {other}");
                self.set_status(Status::NotConnected, &other.to_string());
            }
        }
    }

    /// Free space for each root (SFTP only).
    pub fn fetch_usage(self: &Rc<Self>) {
        let Some(site) = self.state.borrow().site.clone() else {
            return;
        };
        if site.protocol != ferry_core::Protocol::Sftp {
            return;
        }
        let roots: Vec<String> = roots_of(&site).into_iter().map(|r| r.path).collect();
        let browse = self.browse.clone();
        spawn(
            async move {
                let mut out = Vec::new();
                if let Some(s) = browse.lock().await.as_mut() {
                    for r in roots {
                        if let Ok(Some(u)) = s.usage(&r).await {
                            out.push((r, u));
                        }
                    }
                }
                out
            },
            |app, usage| {
                app.st().usage.extend(usage);
                app.render_roots();
            },
        );
    }

    pub fn render_roots(&self) {
        let st = self.state.borrow();
        let Some(site) = &st.site else {
            self.m.roots.set_vec(Vec::new());
            return;
        };
        let tabs: Vec<RootTab> = roots_of(site)
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let u = st.usage.get(&r.path);
                RootTab {
                    label: r.label.clone().into(),
                    free: u
                        .map(|u| format!("{} free", format::size1(u.free)))
                        .unwrap_or_default()
                        .into(),
                    used: u.map(|u| 1.0 - u.free as f32 / u.total.max(1) as f32).unwrap_or(0.0),
                    has_usage: u.is_some(),
                    active: i == st.root,
                }
            })
            .collect();
        self.m.roots.set_vec(tabs);
    }

    pub fn open_root(self: &Rc<Self>, i: usize) {
        let Some(site) = self.state.borrow().site.clone() else {
            return;
        };
        let roots = roots_of(&site);
        let Some(root) = roots.get(i) else { return };
        let dir = self
            .state
            .borrow()
            .last_dir
            .get(&root.path)
            .cloned()
            .unwrap_or_else(|| root.path.clone());
        self.st().root = i;
        self.render_roots();
        self.open_dir(dir);
    }

    fn crumb(self: &Rc<Self>, i: usize) {
        let (root, cwd) = {
            let st = self.state.borrow();
            let Some(site) = &st.site else { return };
            let roots = roots_of(site);
            (roots.get(st.root).cloned(), st.cwd.clone())
        };
        let Some(root) = root else { return };
        let rest = cwd.strip_prefix(root.path.trim_end_matches('/')).unwrap_or("");
        let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
        let mut path = root.path.trim_end_matches('/').to_string();
        for p in parts.iter().take(i) {
            path.push('/');
            path.push_str(p);
        }
        if path.is_empty() {
            path = "/".into();
        }
        self.open_dir(path);
    }

    pub fn go_up(self: &Rc<Self>) {
        let parent = {
            let st = self.state.borrow();
            let Some(site) = &st.site else { return };
            parent_within(&roots_of(site), &st.cwd)
        };
        if let Some(p) = parent {
            self.open_dir(p);
        }
    }

    /// List `dir` through the guarded browsing session.
    pub fn open_dir(self: &Rc<Self>, dir: String) {
        let generation = {
            let mut st = self.st();
            st.list_gen += 1;
            st.list_gen
        };
        self.ui.global::<Remote>().set_loading(true);
        let browse = self.browse.clone();
        let d = dir.clone();
        spawn(
            async move {
                match browse.lock().await.as_mut() {
                    Some(s) => s.list(&d).await,
                    None => Err(RemoteError::Network("not connected".into())),
                }
            },
            move |app, result| {
                if app.state.borrow().list_gen != generation {
                    return; // a newer listing was asked for
                }
                app.ui.global::<Remote>().set_loading(false);
                match result {
                    Ok(entries) => {
                        {
                            let mut st = app.st();
                            st.cwd = dir.clone();
                            st.entries = entries;
                            let order = st.config.remote_sort;
                            sort_entries_by(&mut st.entries, order);
                            st.sel = Default::default();
                            st.auto_reconnected = false;
                            if let Some(site) = st.site.clone() {
                                let roots = roots_of(&site);
                                if let Some(i) = roots.iter().position(|r| root_of(&roots, &dir) == Some(r)) {
                                    st.root = i;
                                    st.last_dir.insert(roots[i].path.clone(), dir.clone());
                                }
                            }
                        }
                        app.render_roots();
                        app.render_listing();
                    }
                    Err(RemoteError::Guard(e)) => {
                        tracing::warn!("refused: {e}");
                        app.message("Outside the allowed drives", &e.to_string(), "");
                    }
                    Err(e) if e.is_retryable() => app.connection_lost(e),
                    Err(e) => {
                        tracing::error!(%dir, "listing failed: {e}");
                        app.message("Couldn't open the folder", &e.to_string(), "");
                    }
                }
            },
        );
    }

    /// Grey out, and reconnect once automatically.
    pub fn connection_lost(self: &Rc<Self>, e: RemoteError) {
        if self.state.borrow().user_disconnected {
            return;
        }
        tracing::warn!("connection lost: {e}");
        let again = !self.state.borrow().auto_reconnected;
        self.set_status(Status::Disconnected, &e.to_string());
        if again {
            self.st().auto_reconnected = true;
            if let Some(site) = self.state.borrow().site.clone() {
                let app = self.clone();
                slint::Timer::single_shot(std::time::Duration::from_secs(1), move || app.connect_site(site));
            }
        }
    }

    fn render_listing(&self) {
        let st = self.state.borrow();
        let tiles: Vec<Tile> = st
            .entries
            .iter()
            .map(|e| {
                let ext = e
                    .name
                    .rsplit_once('.')
                    .map(|(_, x)| x.to_ascii_lowercase())
                    .unwrap_or_default();
                Tile {
                    name: e.name.clone().into(),
                    meta: if e.is_dir() {
                        // The date helps when sorting by newest; the name order hides nothing.
                        match format::date(e.modified) {
                            d if d.is_empty() => "Folder".into(),
                            d => format!("Folder · {d}").into(),
                        }
                    } else {
                        let d = format::date(e.modified);
                        let s = e.size.map(format::size).unwrap_or_default();
                        if d.is_empty() {
                            s.into()
                        } else {
                            format!("{s} · {d}").into()
                        }
                    },
                    is_dir: e.is_dir(),
                    is_video: VIDEO_EXT.contains(&ext.as_str()),
                    selected: false,
                    focused: false,
                }
            })
            .collect();
        self.m.tiles.set_vec(tiles);

        // Breadcrumb: root label / folder / …
        let mut crumbs = Vec::new();
        if let Some(site) = &st.site {
            let roots = roots_of(site);
            if let Some(root) = root_of(&roots, &st.cwd) {
                crumbs.push(Crumb {
                    label: root.label.clone().into(),
                });
                let rest = st.cwd.strip_prefix(root.path.trim_end_matches('/')).unwrap_or("");
                crumbs.extend(
                    rest.split('/')
                        .filter(|p| !p.is_empty())
                        .map(|p| Crumb { label: p.into() }),
                );
            }
        }
        self.m.crumbs.set_vec(crumbs);

        let files: Vec<_> = st.entries.iter().filter(|e| !e.is_dir()).collect();
        let bytes: u64 = files.iter().filter_map(|e| e.size).sum();
        let n = st.entries.len();
        let info = if n == 0 {
            String::new()
        } else if files.is_empty() {
            format!("{n} item{}", if n == 1 { "" } else { "s" })
        } else {
            format!("{n} item{} · {}", if n == 1 { "" } else { "s" }, format::size(bytes))
        };
        self.ui.global::<Remote>().set_folder_info(info.into());
        drop(st);
        self.render_selection();
    }

    /// Update tiles' selected/focused flags in place, and the summary, button and strip.
    pub fn render_selection(&self) {
        let st = self.state.borrow();
        for i in 0..self.m.tiles.row_count() {
            if let Some(mut t) = self.m.tiles.row_data(i) {
                let (sel, foc) = (st.sel.selected.contains(&i), st.sel.focus == Some(i));
                if t.selected != sel || t.focused != foc {
                    t.selected = sel;
                    t.focused = foc;
                    self.m.tiles.set_row_data(i, t);
                }
            }
        }
        let r = self.ui.global::<Remote>();
        let any = !st.sel.is_empty() && st.status == Status::Connected;
        r.set_selection_summary(summary(&st.entries, &st.sel).into());
        r.set_can_copy(any);
        if r.get_strip_state() != 2 {
            r.set_strip_state(if any { 1 } else { 0 });
        }
        r.set_copy_tooltip(format!("Copy to {}", st.local_dir.display()).into());
    }

    /// Keyboard in the remote pane. Returns true if the key was used.
    fn key(self: &Rc<Self>, text: &str, ctrl: bool, shift: bool, alt: bool) -> bool {
        use slint::platform::Key;
        let is = |k: Key| text == slint::SharedString::from(k).as_str();
        let n = self.state.borrow().entries.len();
        let cols = self.ui.global::<Remote>().get_columns().max(1) as isize;
        let mv = |d: isize| {
            self.st().sel.move_focus(d, n, shift);
            self.render_selection();
            true
        };
        if is(Key::LeftArrow) && !alt {
            return mv(-1);
        }
        if is(Key::RightArrow) {
            return mv(1);
        }
        if is(Key::UpArrow) && alt {
            self.go_up();
            return true;
        }
        if is(Key::UpArrow) {
            return mv(-cols);
        }
        if is(Key::DownArrow) {
            return mv(cols);
        }
        if is(Key::Backspace) {
            self.go_up();
            return true;
        }
        if is(Key::Escape) {
            self.st().sel.clear();
            self.render_selection();
            return true;
        }
        if text == " " {
            self.st().sel.toggle_focus();
            self.render_selection();
            return true;
        }
        if is(Key::Return) {
            let action = {
                let st = self.state.borrow();
                enter_action(&st.entries, &st.sel)
            };
            match action {
                EnterAction::Open(i) => {
                    let p = self.state.borrow().entries.get(i).map(|e| e.path.clone());
                    if let Some(p) = p {
                        self.open_dir(p);
                    }
                }
                EnterAction::Copy => self.copy_selection(),
                EnterAction::Nothing => {}
            }
            return true;
        }
        if ctrl {
            match text.to_ascii_lowercase().as_str() {
                "a" => {
                    self.st().sel.select_all(n);
                    self.render_selection();
                    return true;
                }
                "c" => {
                    self.copy_selection();
                    return true;
                }
                d if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit() && c != '0') => {
                    let i = d.parse::<usize>().unwrap_or(1) - 1;
                    self.open_root(i);
                    return true;
                }
                _ => {}
            }
        }
        false
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}
