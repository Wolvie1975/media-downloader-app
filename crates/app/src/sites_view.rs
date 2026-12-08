//! Site Manager, the connect field, and the dialogs around connecting.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use ferry_core::config::slugify;
use ferry_core::filezilla;
use ferry_core::guard::normalize;
use ferry_core::{AuthMethod, Protocol, RemoteError, Root, Secrets, Session, Site};
use slint::ComponentHandle;

use crate::app::{App, Pending, Retry, Status};
use crate::bridge::spawn;
use crate::state::{clean_host, parse_connect};
use crate::{Dialogs, PickerDir, RootEdit, SiteItem, Sites};

const ADHOC_ID: &str = "unsaved";

pub fn wire(app: &Rc<App>) {
    let g = app.ui.global::<crate::Shell>();
    let a = app.clone();
    g.on_connect(move |t| a.connect_field(&t));
    let a = app.clone();
    g.on_open_site_manager(move || {
        let current = a
            .state
            .borrow()
            .site
            .clone()
            .filter(|_| !a.state.borrow().adhoc)
            .map(|s| s.id);
        a.open_site_manager(current);
    });
    let a = app.clone();
    g.on_save_adhoc(move || {
        let site = a.state.borrow().site.clone();
        a.open_site_manager(None);
        if let Some(s) = site {
            a.fill_form(&s);
            a.ui.global::<Sites>().set_current(-1);
            a.st().form.editing = None;
        }
    });
    let a = app.clone();
    g.on_show_about(move || a.ui.global::<Dialogs>().set_open(7));

    let d = app.ui.global::<Dialogs>();
    let a = app.clone();
    d.on_trust(move || a.trust_pending());
    let a = app.clone();
    d.on_cancel(move || {
        a.st().pending = Pending::None;
        a.ui.global::<Dialogs>().set_open(0);
        a.ui.global::<Sites>().set_testing(false);
    });
    let a = app.clone();
    d.on_ok(move || a.ui.global::<Dialogs>().set_open(0));
    let a = app.clone();
    d.on_password(move |pw, save| a.password_entered(pw.to_string(), save));

    let s = app.ui.global::<Sites>();
    let a = app.clone();
    s.on_select(move |i| {
        let site = a.state.borrow().config.sites.get(i as usize).cloned();
        if let Some(site) = site {
            a.ui.global::<Sites>().set_current(i);
            a.st().form.editing = Some(site.id.clone());
            a.fill_form(&site);
        }
    });
    let a = app.clone();
    s.on_new_site(move || a.new_form());
    let a = app.clone();
    s.on_import_filezilla(move || a.import_filezilla());
    let a = app.clone();
    s.on_save(move || a.save_form());
    let a = app.clone();
    s.on_delete(move || a.delete_site());
    let a = app.clone();
    s.on_test(move || a.test_form());
    let a = app.clone();
    s.on_close(move || {
        a.close_picker();
        a.ui.global::<Sites>().set_visible(false);
        a.ui.invoke_focus_remote();
    });
    let a = app.clone();
    s.on_protocol_changed(move |p| {
        let s = a.ui.global::<Sites>();
        let port = s.get_port();
        if port.is_empty() || port == "22" || port == "21" {
            s.set_port(if p == 0 { "22" } else { "21" }.into());
        }
        if p != 0 {
            s.set_auth(0);
        }
    });
    let a = app.clone();
    s.on_add_root(move || {
        let n = a.st().form.roots.len() + 1;
        a.st().form.roots.push((format!("Media {n}"), String::new()));
        a.render_root_edits(None);
    });
    let a = app.clone();
    s.on_remove_root(move |i| {
        let i = i as usize;
        if i < a.state.borrow().form.roots.len() {
            a.st().form.roots.remove(i);
        }
        a.render_root_edits(None);
    });
    let a = app.clone();
    s.on_root_edited(move |i, label, path| {
        if let Some(r) = a.st().form.roots.get_mut(i as usize) {
            *r = (label.to_string(), path.to_string());
        }
    });
    let a = app.clone();
    s.on_browse_root(move |i| a.open_picker(i as usize));
    let a = app.clone();
    s.on_picker_open_dir(move |p| a.picker_list(p.to_string()));
    let a = app.clone();
    s.on_picker_up(move || {
        let p = a.state.borrow().form.picker_path.clone();
        if let Some(parent) = ferry_core::guard::parent_within(&[], &p) {
            a.picker_list(parent);
        }
    });
    let a = app.clone();
    s.on_picker_choose(move || {
        let (i, path) = {
            let st = a.state.borrow();
            (st.form.picker_for, st.form.picker_path.clone())
        };
        if let Some(i) = i
            && let Some(r) = a.st().form.roots.get_mut(i)
        {
            r.1 = path;
        }
        a.close_picker();
        a.render_root_edits(None);
    });
    let a = app.clone();
    s.on_picker_cancel(move || a.close_picker());
    s.on_pick_key(|| {
        spawn(
            async {
                let start = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".ssh"));
                let mut d = rfd::AsyncFileDialog::new().set_title("Choose an SSH key");
                if let Some(s) = start {
                    d = d.set_directory(s);
                }
                d.pick_file().await.map(|f| f.path().to_path_buf())
            },
            |app, p| {
                if let Some(p) = p {
                    app.ui.global::<Sites>().set_key_path(p.display().to_string().into());
                }
            },
        )
    });
    s.on_pick_download(|| {
        spawn(
            async {
                rfd::AsyncFileDialog::new()
                    .set_title("Download folder")
                    .pick_folder()
                    .await
                    .map(|f| f.path().to_path_buf())
            },
            |app, p| {
                if let Some(p) = p {
                    app.ui
                        .global::<Sites>()
                        .set_download_dir(p.display().to_string().into());
                }
            },
        )
    });
}

impl App {
    /// Connect field: a saved site (same host and user) is used with its roots; otherwise
    /// connect once to the whole server and offer "Save as site".
    fn connect_field(self: &Rc<Self>, text: &str) {
        let Some((protocol, user, host, port)) = parse_connect(text) else {
            self.message(
                "Can't read that address",
                "Use sftp://user@host:port, ftps://… or ftp://…",
                "",
            );
            return;
        };
        let saved = self
            .state
            .borrow()
            .config
            .sites
            .iter()
            .find(|s| s.host.eq_ignore_ascii_case(&host) && s.user == user && s.protocol == protocol)
            .cloned();
        match saved {
            Some(s) => {
                self.set_adhoc(false);
                self.connect_site(s);
            }
            None => {
                let site = Site {
                    id: ADHOC_ID.into(),
                    name: host.clone(),
                    protocol,
                    host,
                    port,
                    user,
                    auth: if protocol == Protocol::Sftp && std::env::var_os("SSH_AUTH_SOCK").is_some() {
                        AuthMethod::Agent
                    } else {
                        AuthMethod::Password
                    },
                    roots: Vec::new(),
                    download_dir: None,
                };
                self.set_adhoc(true);
                self.connect_site(site);
            }
        }
    }

    fn set_adhoc(&self, adhoc: bool) {
        self.st().adhoc = adhoc;
        self.ui.global::<crate::Shell>().set_adhoc(adhoc);
    }

    fn trust_pending(self: &Rc<Self>) {
        let pending = std::mem::replace(&mut self.st().pending, Pending::None);
        self.ui.global::<Dialogs>().set_open(0);
        if let Pending::HostKey { host, port, pin, then } = pending {
            if let Err(e) = self.hostkeys.trust_pin(&host, port, &pin) {
                self.message("Couldn't save the key", &e.to_string(), "");
                return;
            }
            tracing::info!(%host, port, "host trusted");
            match then {
                Retry::Connect(site) => self.connect_site(site),
                Retry::Test => self.test_form(),
            }
        }
    }

    fn password_entered(self: &Rc<Self>, pw: String, save: bool) {
        let pending = std::mem::replace(&mut self.st().pending, Pending::None);
        self.ui.global::<Dialogs>().set_open(0);
        let Pending::Password { site } = pending else { return };
        let key = matches!(site.auth, AuthMethod::Key { .. });
        if key {
            self.secrets.remember_key_passphrase(&site.id, &pw);
        } else {
            self.secrets.remember_password(&site.id, &pw);
        }
        if save && site.id != ADHOC_ID {
            let (secrets, id) = (self.secrets.clone(), site.id.clone());
            spawn(
                async move {
                    tokio::task::spawn_blocking(move || {
                        if key {
                            secrets.set_key_passphrase(&id, &pw)
                        } else {
                            secrets.set_password(&id, &pw)
                        }
                    })
                    .await
                },
                |app, r| {
                    if let Ok(Err(e)) = r {
                        tracing::error!("keyring: {e}");
                        app.message("Couldn't save to the keyring", &e.to_string(), "");
                    }
                },
            );
        }
        self.connect_site(site);
    }

    // ---- Site Manager --------------------------------------------------------------------

    pub fn open_site_manager(self: &Rc<Self>, select: Option<String>) {
        self.render_site_list();
        let idx = select.and_then(|id| self.state.borrow().config.sites.iter().position(|s| s.id == id));
        match idx {
            Some(i) => {
                let site = self.state.borrow().config.sites[i].clone();
                self.ui.global::<Sites>().set_current(i as i32);
                self.st().form.editing = Some(site.id.clone());
                self.fill_form(&site);
            }
            None => self.new_form(),
        }
        self.ui.global::<Sites>().set_visible(true);
    }

    fn render_site_list(&self) {
        let items: Vec<SiteItem> = self
            .state
            .borrow()
            .config
            .sites
            .iter()
            .map(|s| SiteItem {
                id: s.id.clone().into(),
                name: s.name.clone().into(),
                proto: format!("{} · {}", s.protocol.label(), s.host).into(),
            })
            .collect();
        self.m.sites.set_vec(items);
    }

    fn new_form(&self) {
        let s = self.ui.global::<Sites>();
        s.set_current(-1);
        s.set_name("".into());
        s.set_protocol(0);
        s.set_host("".into());
        s.set_port("22".into());
        s.set_user(std::env::var("USER").unwrap_or_default().into());
        s.set_auth(0);
        s.set_password("".into());
        s.set_has_saved_password(false);
        s.set_key_path("".into());
        s.set_passphrase("".into());
        s.set_download_dir("".into());
        s.set_error("".into());
        s.set_test_message("".into());
        let mut st = self.st();
        st.form.editing = None;
        st.form.roots.clear();
        drop(st);
        self.render_root_edits(None);
    }

    fn fill_form(self: &Rc<Self>, site: &Site) {
        let s = self.ui.global::<Sites>();
        s.set_name(site.name.clone().into());
        s.set_protocol(match site.protocol {
            Protocol::Sftp => 0,
            Protocol::Ftps => 1,
            Protocol::Ftp => 2,
        });
        s.set_host(site.host.clone().into());
        s.set_port(site.port.to_string().into());
        s.set_user(site.user.clone().into());
        s.set_password("".into());
        s.set_passphrase("".into());
        match &site.auth {
            AuthMethod::Password => {
                s.set_auth(0);
                s.set_key_path("".into());
            }
            AuthMethod::Key { path } => {
                s.set_auth(1);
                s.set_key_path(path.display().to_string().into());
            }
            AuthMethod::Agent => {
                s.set_auth(2);
                s.set_key_path("".into());
            }
        }
        s.set_download_dir(
            site.download_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
                .into(),
        );
        s.set_error("".into());
        s.set_test_message("".into());
        self.st().form.roots = site.roots.iter().map(|r| (r.label.clone(), r.path.clone())).collect();
        self.render_root_edits(None);
        // Is a password already saved? (Off the UI thread: the keyring is D-Bus.)
        let (secrets, id) = (self.secrets.clone(), site.id.clone());
        s.set_has_saved_password(false);
        spawn(
            async move {
                tokio::task::spawn_blocking(move || secrets.password(&id).ok().flatten().is_some())
                    .await
                    .unwrap_or(false)
            },
            |app, has| app.ui.global::<Sites>().set_has_saved_password(has),
        );
    }

    /// `status`: per-root test results (ok, note).
    fn render_root_edits(&self, status: Option<&[(bool, String)]>) {
        let rows: Vec<RootEdit> = self
            .state
            .borrow()
            .form
            .roots
            .iter()
            .enumerate()
            .map(|(i, (label, path))| {
                let st = status.and_then(|s| s.get(i));
                RootEdit {
                    label: label.clone().into(),
                    path: path.clone().into(),
                    status: match st {
                        None => 0,
                        Some((true, _)) => 1,
                        Some((false, _)) => 2,
                    },
                    note: st.map(|(_, n)| n.clone()).unwrap_or_default().into(),
                }
            })
            .collect();
        self.m.root_edits.set_vec(rows);
    }

    /// Build a site from the form. Err = a message for the user.
    fn form_site(&self) -> Result<Site, String> {
        let s = self.ui.global::<Sites>();
        let name = s.get_name().trim().to_string();
        let (host, port_in_host) = clean_host(&s.get_host());
        let user = s.get_user().trim().to_string();
        if host.is_empty() || user.is_empty() {
            return Err("Host and user are required.".into());
        }
        let protocol = match s.get_protocol() {
            1 => Protocol::Ftps,
            2 => Protocol::Ftp,
            _ => Protocol::Sftp,
        };
        // The port is optional: empty means the protocol's standard port.
        let port_text = s.get_port().trim().to_string();
        let port: u16 = if port_text.is_empty() {
            port_in_host.unwrap_or(protocol.default_port())
        } else {
            port_text
                .parse()
                .map_err(|_| "The port must be a number (or leave it empty).".to_string())?
        };
        let auth = match (protocol, s.get_auth()) {
            (Protocol::Sftp, 1) => {
                let p = s.get_key_path().trim().to_string();
                if p.is_empty() {
                    return Err("Choose a key file.".into());
                }
                let p = match (p.strip_prefix("~/"), std::env::var_os("HOME")) {
                    (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
                    _ => PathBuf::from(p),
                };
                AuthMethod::Key { path: p }
            }
            (Protocol::Sftp, 2) => AuthMethod::Agent,
            _ => AuthMethod::Password,
        };
        let mut roots = Vec::new();
        for (label, path) in &self.state.borrow().form.roots {
            if path.trim().is_empty() {
                continue;
            }
            let p = normalize(path.trim()).map_err(|e| format!("Drive \"{label}\": {e}"))?;
            let label = if label.trim().is_empty() {
                p.clone()
            } else {
                label.trim().to_string()
            };
            roots.push(Root { label, path: p });
        }
        let editing = self.state.borrow().form.editing.clone();
        let id = match editing {
            Some(id) => id,
            None => {
                let base = slugify(if name.is_empty() { &host } else { &name });
                let taken = |id: &str| self.state.borrow().config.sites.iter().any(|s| s.id == id) || id == ADHOC_ID;
                let mut id = base.clone();
                let mut n = 2;
                while taken(&id) {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                id
            }
        };
        let dl = s.get_download_dir().trim().to_string();
        Ok(Site {
            id,
            name: if name.is_empty() { host.clone() } else { name },
            protocol,
            host,
            port,
            user,
            auth,
            roots,
            download_dir: (!dl.is_empty()).then(|| PathBuf::from(dl)),
        })
    }

    /// Secrets typed in the form, for a test (memory only) or to save.
    fn form_secrets(&self) -> (Option<String>, Option<String>) {
        let s = self.ui.global::<Sites>();
        let pw = s.get_password().to_string();
        let pp = s.get_passphrase().to_string();
        ((!pw.is_empty()).then_some(pw), (!pp.is_empty()).then_some(pp))
    }

    fn save_form(self: &Rc<Self>) {
        let site = match self.form_site() {
            Ok(s) => s,
            Err(e) => {
                self.ui.global::<Sites>().set_error(e.into());
                return;
            }
        };
        let (pw, pp) = self.form_secrets();
        let was_adhoc_connected = self.state.borrow().adhoc;
        {
            let mut st = self.st();
            match st.config.sites.iter_mut().find(|s| s.id == site.id) {
                Some(s) => *s = site.clone(),
                None => st.config.sites.push(site.clone()),
            }
            st.form.editing = Some(site.id.clone());
        }
        if let Some(pw) = &pw {
            self.secrets.remember_password(&site.id, pw);
        }
        if let Some(pp) = &pp {
            self.secrets.remember_key_passphrase(&site.id, pp);
        }
        // Passwords go to the keyring only, never the config file.
        if pw.is_some() || pp.is_some() {
            let (secrets, id) = (self.secrets.clone(), site.id.clone());
            spawn(
                async move {
                    tokio::task::spawn_blocking(move || {
                        if let Some(pw) = pw {
                            secrets.set_password(&id, &pw)?;
                        }
                        if let Some(pp) = pp {
                            secrets.set_key_passphrase(&id, &pp)?;
                        }
                        Ok::<_, RemoteError>(())
                    })
                    .await
                },
                |app, r| {
                    if let Ok(Err(e)) = r {
                        app.ui
                            .global::<Sites>()
                            .set_error(format!("Saved, but the keyring refused the password: {e}").into());
                    }
                },
            );
        }
        if was_adhoc_connected {
            self.set_adhoc(false);
        }
        self.save_config();
        self.render_site_list();
        let idx = self
            .state
            .borrow()
            .config
            .sites
            .iter()
            .position(|s| s.id == site.id)
            .unwrap_or(0);
        let s = self.ui.global::<Sites>();
        s.set_current(idx as i32);
        s.set_error("".into());
        s.set_test_message("Saved.".into());
        tracing::info!(site = %site.id, "site saved");
        if self.state.borrow().status == Status::NoSites {
            self.set_status(Status::NotConnected, "");
        }
        // Connect if nothing else is connected, or reconnect if this is the open site.
        let current = self.state.borrow().site.as_ref().map(|s| s.id.clone());
        let status = self.state.borrow().status;
        if current.as_deref() == Some(&site.id) || status != Status::Connected || was_adhoc_connected {
            self.connect_site(site);
        }
    }

    /// Import FileZilla's Site Manager: its own file if found, else one the user picks.
    fn import_filezilla(self: &Rc<Self>) {
        spawn(
            async {
                if let Ok(p) = filezilla::find() {
                    return Some(p);
                }
                rfd::AsyncFileDialog::new()
                    .set_title("FileZilla site list (sitemanager.xml or an exported .xml)")
                    .add_filter("FileZilla XML", &["xml"])
                    .pick_file()
                    .await
                    .map(|f| f.path().to_path_buf())
            },
            |app, p| {
                if let Some(p) = p {
                    app.import_filezilla_from(&p);
                }
            },
        );
    }

    fn import_filezilla_from(self: &Rc<Self>, path: &std::path::Path) {
        let import = match filezilla::import_file(path) {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!("FileZilla import failed: {e}");
                self.message("Import from FileZilla", "Couldn't read that file.", &e.to_string());
                return;
            }
        };
        let (added, skipped) = filezilla::merge(&mut self.st().config, import, &[ADHOC_ID]);
        tracing::info!(file = %path.display(), added = added.len(), skipped = skipped.len(), "FileZilla import");

        // Passwords go to the keyring only, never the config file.
        let passwords: Vec<(String, String)> = added
            .iter()
            .filter_map(|s| s.password.as_ref().map(|p| (s.site.id.clone(), p.expose().to_string())))
            .collect();
        for (id, pw) in &passwords {
            self.secrets.remember_password(id, pw);
        }
        if !passwords.is_empty() {
            let secrets = self.secrets.clone();
            spawn(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let mut failed = 0;
                        for (id, pw) in passwords {
                            if let Err(e) = secrets.set_password(&id, &pw) {
                                tracing::warn!(site = %id, "keyring refused an imported password: {e}");
                                failed += 1;
                            }
                        }
                        failed
                    })
                    .await
                    .unwrap_or(0)
                },
                |app, failed| {
                    if failed > 0 {
                        app.ui.global::<Sites>().set_error(
                            format!(
                                "The keyring refused {failed} imported password(s); you'll be asked when connecting."
                            )
                            .into(),
                        );
                    }
                },
            );
        }

        if !added.is_empty() {
            self.save_config();
            if self.state.borrow().status == Status::NoSites {
                self.set_status(Status::NotConnected, "");
            }
        }
        self.render_site_list();
        if let Some(first) = added.first() {
            let id = first.site.id.clone();
            self.open_site_manager(Some(id));
        }

        let mut detail = Vec::new();
        for s in &added {
            let mut line = format!("+ {} ({} · {})", s.site.name, s.site.protocol.label(), s.site.host);
            if let Some(n) = &s.note {
                line.push_str(&format!(": {n}"));
            }
            detail.push(line);
        }
        for (name, why) in &skipped {
            detail.push(format!("– {name}: {why}"));
        }
        for line in &detail {
            tracing::info!("FileZilla import: {line}");
        }
        const MAX_LINES: usize = 15;
        if detail.len() > MAX_LINES {
            let more = detail.len() - (MAX_LINES - 1);
            detail.truncate(MAX_LINES - 1);
            detail.push(format!("… and {more} more (see the log)"));
        }
        let body = match (added.len(), skipped.len()) {
            (0, 0) => "The file has no sites.".to_string(),
            (0, k) => format!("Nothing new to import ({k} skipped)."),
            (n, 0) => format!(
                "Imported {n} site(s) from {}. Each one can browse the whole server until you add allowed folders.",
                path.display()
            ),
            (n, k) => format!(
                "Imported {n} site(s), skipped {k}, from {}. Each one can browse the whole server until you add allowed folders.",
                path.display()
            ),
        };
        self.message("Import from FileZilla", &body, &detail.join("\n"));
    }

    fn delete_site(self: &Rc<Self>) {
        let Some(id) = self.state.borrow().form.editing.clone() else {
            return;
        };
        self.st().config.sites.retain(|s| s.id != id);
        self.save_config();
        let secrets = self.secrets.clone();
        let id2 = id.clone();
        spawn(
            async move { tokio::task::spawn_blocking(move || secrets.forget(&id2)).await },
            |_, _| {},
        );
        let was_current = self.state.borrow().site.as_ref().is_some_and(|s| s.id == id);
        if was_current {
            let browse = self.browse.clone();
            spawn(
                async move {
                    if let Some(mut s) = browse.lock().await.take() {
                        s.close().await;
                    }
                },
                |_, _| {},
            );
            self.st().site = None;
            self.m.tiles.set_vec(Vec::new());
            self.m.roots.set_vec(Vec::new());
            self.ui.global::<crate::Shell>().set_title_site("".into());
        }
        let none_left = self.state.borrow().config.sites.is_empty();
        if was_current || none_left {
            self.set_status(
                if none_left {
                    Status::NoSites
                } else {
                    Status::NotConnected
                },
                "",
            );
        }
        self.render_site_list();
        self.new_form();
        tracing::info!(site = %id, "site deleted");
    }

    /// Connect with the form's settings and list each root.
    fn test_form(self: &Rc<Self>) {
        let site = match self.form_site() {
            Ok(s) => s,
            Err(e) => {
                self.ui.global::<Sites>().set_error(e.into());
                return;
            }
        };
        let (pw, pp) = self.form_secrets();
        let secrets = Secrets::memory_only();
        // Typed secrets win; otherwise use what's saved.
        let saved = self.secrets.clone();
        let s = self.ui.global::<Sites>();
        s.set_testing(true);
        s.set_error("".into());
        s.set_test_message(format!("Connecting to {}…", site.host).into());
        let hostkeys = self.hostkeys.clone();
        let s2 = site.clone();
        spawn(
            async move {
                let id = s2.id.clone();
                let (pw, pp) = tokio::task::spawn_blocking(move || {
                    (
                        pw.or_else(|| saved.password(&id).ok().flatten().map(|r| r.expose().to_string())),
                        pp.or_else(|| saved.key_passphrase(&id).ok().flatten().map(|r| r.expose().to_string())),
                    )
                })
                .await
                .unwrap_or_default();
                if let Some(pw) = pw {
                    secrets.remember_password(&s2.id, &pw);
                }
                if let Some(pp) = pp {
                    secrets.remember_key_passphrase(&s2.id, &pp);
                }
                let mut session = Session::open_unrestricted(&s2, &secrets, &hostkeys).await?;
                let mut results = Vec::new();
                for r in &s2.roots {
                    results.push(match session.list(&r.path).await {
                        Ok(entries) => (true, format!("{} items", entries.len())),
                        Err(e) => (false, e.to_string()),
                    });
                }
                session.close().await;
                Ok::<_, RemoteError>(results)
            },
            move |app, result| {
                let s = app.ui.global::<Sites>();
                s.set_testing(false);
                match result {
                    Ok(results) => {
                        let bad = results.iter().filter(|(ok, _)| !ok).count();
                        s.set_test_message(
                            if site.roots.is_empty() {
                                "✓ Connected. No allowed drives: Ferry will show the whole server.".to_string()
                            } else if bad == 0 {
                                format!("✓ Connected. All {} drives can be listed.", results.len())
                            } else {
                                format!("Connected, but {bad} drive(s) can't be listed (marked !).")
                            }
                            .into(),
                        );
                        app.render_root_edits(Some(&results));
                    }
                    Err(RemoteError::HostKeyUnknown {
                        host,
                        port,
                        fingerprint,
                        pin,
                    }) => {
                        app.st().pending = Pending::HostKey {
                            host: host.clone(),
                            port,
                            pin,
                            then: Retry::Test,
                        };
                        let d = app.ui.global::<Dialogs>();
                        d.set_title(format!("First time connecting to {host}").into());
                        d.set_body("Check that this fingerprint matches the server's before you trust it.".into());
                        d.set_detail(fingerprint.into());
                        d.set_open(1);
                        s.set_test_message("".into());
                    }
                    Err(e) => {
                        s.set_test_message("".into());
                        s.set_error(e.to_string().into());
                    }
                }
            },
        );
    }

    // ---- Remote folder picker (setup only, unrestricted, discarded afterwards) ------------

    fn open_picker(self: &Rc<Self>, i: usize) {
        let site = match self.form_site() {
            Ok(s) => s,
            Err(e) => {
                self.ui.global::<Sites>().set_error(e.into());
                return;
            }
        };
        let (pw, pp) = self.form_secrets();
        let saved = self.secrets.clone();
        let hostkeys = self.hostkeys.clone();
        let start = self
            .state
            .borrow()
            .form
            .roots
            .get(i)
            .map(|r| r.1.clone())
            .filter(|p| p.starts_with('/'));
        self.st().form.picker_for = Some(i);
        let s = self.ui.global::<Sites>();
        s.set_picker_open(true);
        s.set_picker_loading(true);
        spawn(
            async move {
                let secrets = Secrets::memory_only();
                let id = site.id.clone();
                let (pw, pp) = tokio::task::spawn_blocking(move || {
                    (
                        pw.or_else(|| saved.password(&id).ok().flatten().map(|r| r.expose().to_string())),
                        pp.or_else(|| saved.key_passphrase(&id).ok().flatten().map(|r| r.expose().to_string())),
                    )
                })
                .await
                .unwrap_or_default();
                if let Some(pw) = pw {
                    secrets.remember_password(&site.id, &pw);
                }
                if let Some(pp) = pp {
                    secrets.remember_key_passphrase(&site.id, &pp);
                }
                Session::open_unrestricted(&site, &secrets, &hostkeys).await
            },
            move |app, result| match result {
                Ok(session) => {
                    app.st().form.picker_session = Some(Arc::new(tokio::sync::Mutex::new(session)));
                    app.picker_list(start.unwrap_or_else(|| "/".into()));
                }
                Err(e) => {
                    app.close_picker();
                    let msg = match e {
                        RemoteError::HostKeyUnknown { .. } => {
                            "Use Test connection first to trust the server.".to_string()
                        }
                        other => other.to_string(),
                    };
                    app.ui.global::<Sites>().set_error(msg.into());
                }
            },
        );
    }

    fn picker_list(self: &Rc<Self>, path: String) {
        let Some(session) = self.state.borrow().form.picker_session.clone() else {
            return;
        };
        self.ui.global::<Sites>().set_picker_loading(true);
        let p = path.clone();
        spawn(
            async move { session.lock().await.list(&p).await },
            move |app, result| {
                let s = app.ui.global::<Sites>();
                s.set_picker_loading(false);
                match result {
                    Ok(entries) => {
                        app.st().form.picker_path = path.clone();
                        s.set_picker_path(path.into());
                        let dirs: Vec<PickerDir> = entries
                            .into_iter()
                            .filter(|e| e.is_dir())
                            .map(|e| PickerDir {
                                name: e.name.into(),
                                path: e.path.into(),
                            })
                            .collect();
                        app.m.picker.set_vec(dirs);
                    }
                    Err(e) => s.set_error(e.to_string().into()),
                }
            },
        );
    }

    fn close_picker(&self) {
        let session = self.st().form.picker_session.take();
        if let Some(s) = session {
            crate::bridge::rt().spawn(async move { s.lock().await.close().await });
        }
        self.st().form.picker_for = None;
        self.m.picker.set_vec(Vec::new());
        self.ui.global::<Sites>().set_picker_open(false);
    }
}
