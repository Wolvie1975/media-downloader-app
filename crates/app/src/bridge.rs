//! Core → UI plumbing: the tokio runtime, and running async work whose result comes back
//! to the UI thread through `slint::invoke_from_event_loop`.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::sync::OnceLock;

use crate::app::App;

static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

pub fn set_runtime(handle: tokio::runtime::Handle) {
    let _ = RUNTIME.set(handle);
}

pub fn rt() -> &'static tokio::runtime::Handle {
    RUNTIME.get().expect("runtime set at startup")
}

pub fn set_app(app: Rc<App>) {
    APP.with(|a| *a.borrow_mut() = Some(app));
}

/// Run `f` with the app, on the UI thread.
pub fn with_app(f: impl FnOnce(&Rc<App>)) {
    let app = APP.with(|a| a.borrow().clone());
    if let Some(app) = app {
        f(&app);
    }
}

/// Run `fut` on the runtime and hand its output to `done` on the UI thread.
pub fn spawn<T, F, D>(fut: F, done: D)
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
    D: FnOnce(&Rc<App>, T) + Send + 'static,
{
    rt().spawn(async move {
        let out = fut.await;
        let _ = slint::invoke_from_event_loop(move || with_app(|app| done(app, out)));
    });
}

/// Run `f` on the UI thread later (from any thread).
pub fn ui(f: impl FnOnce(&Rc<App>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}
