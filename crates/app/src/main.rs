//! Ferry: download-only SFTP / FTPS / FTP client.

mod app;
mod bridge;
mod format;
mod local_view;
mod log_view;
mod queue_view;
mod remote_view;
mod sites_view;
mod state;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use ferry_core::drives::BreakdownCache;
use ferry_core::transfer::{session_factory, spawn_engine};
use ferry_core::{Config, HostKeys, Secrets};
use slint::ComponentHandle;

use crate::app::{App, AppState, Models, Pending, SiteForm, Status};

slint::include_modules!();

pub const APP_ID: &str = "io.github.wolvie1975.Ferry";

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("FERRY_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    // Tokio on its own threads; Slint on the main thread.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .build()?;
    bridge::set_runtime(runtime.handle().clone());

    let config = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("config: {e}; starting with defaults (the file is left as it is)");
            Config::default()
        }
    };
    let secrets = Secrets::new();
    let hostkeys = HostKeys::load()?;
    let sites = Arc::new(RwLock::new(config.sites.clone()));
    let workers = config.transfers.workers();

    let (engine, events) = {
        let _guard = runtime.enter();
        spawn_engine(
            config.transfers.clone(),
            session_factory(sites.clone(), secrets.clone(), hostkeys.clone()),
        )
    };

    let _ = slint::set_xdg_app_id(APP_ID);
    let ui = AppWindow::new()?;
    let m = Models::new();
    m.attach(&ui);

    let local_dir = config
        .last_local_dir
        .clone()
        .filter(|p| p.is_dir())
        .or_else(|| directories::UserDirs::new().and_then(|u| u.download_dir().map(|d| d.to_path_buf())))
        .or_else(|| std::env::var_os("HOME").map(Into::into))
        .unwrap_or_else(|| "/".into());
    let first_site = config.sites.first().cloned();
    let no_sites = config.sites.is_empty();

    let state = AppState {
        config,
        site: None,
        adhoc: false,
        status: Status::NoSites,
        auto_reconnected: false,
        root: 0,
        cwd: String::new(),
        entries: Vec::new(),
        sel: Default::default(),
        list_gen: 0,
        last_dir: Default::default(),
        usage: Default::default(),
        local_dir: local_dir.clone(),
        local_entries: Vec::new(),
        local_sel: None,
        drives: Vec::new(),
        breakdowns: BreakdownCache::load(),
        scanning: Default::default(),
        last_rescan: Default::default(),
        jobs: Default::default(),
        exists_queue: Default::default(),
        exists_rest: None,
        pending: Pending::None,
        form: SiteForm::default(),
    };

    let app = Rc::new(App {
        ui: ui.clone_strong(),
        state: RefCell::new(state),
        m,
        engine,
        sites,
        secrets,
        hostkeys,
        browse: Arc::new(tokio::sync::Mutex::new(None)),
        workers,
    });
    bridge::set_app(app.clone());

    remote_view::wire(&app);
    local_view::wire(&app);
    queue_view::wire(&app);
    sites_view::wire(&app);
    log_view::wire(&app);
    queue_view::pump(events);

    app.render_queue_status();
    app.refresh_drives();
    app.open_local(local_dir);
    if no_sites {
        app.set_status(
            Status::NoSites,
            "Ferry copies files from a server to this computer. It never changes the server.",
        );
    } else if let Some(site) = first_site {
        app.connect_site(site);
    }
    ui.invoke_focus_remote();
    ui.run()?;

    drop(app);
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    Ok(())
}
