//! Engine events → the queue panel. Progress is coalesced to at most 10 UI updates a second.

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use ferry_core::OnExists;
use ferry_core::transfer::{Command, Event, JobId};
use slint::{ComponentHandle, Model, VecModel};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::app::{App, JobInfo};
use crate::bridge::{rt, ui};
use crate::format;
use crate::state::copy_selection;
use crate::{Dialogs, Queue, QueueRow, Remote};

const STATE_QUEUED: i32 = 0;
const STATE_RUNNING: i32 = 1;
const STATE_DONE: i32 = 2;
const STATE_FAILED: i32 = 3;
const STATE_CANCELLED: i32 = 4;
const STATE_SKIPPED: i32 = 5;
const STATE_WAITING: i32 = 6;

/// Forward engine events to the UI thread in batches, keeping only the latest progress per job.
pub fn pump(mut rx: UnboundedReceiver<Event>) {
    rt().spawn(async move {
        loop {
            let Some(first) = rx.recv().await else { return };
            let mut batch = vec![first];
            tokio::time::sleep(Duration::from_millis(100)).await;
            while let Ok(e) = rx.try_recv() {
                batch.push(e);
            }
            // Coalesce: keep the last Progress per job, in order with everything else.
            let mut last_progress: HashMap<JobId, usize> = HashMap::new();
            for (i, e) in batch.iter().enumerate() {
                if let Event::Progress { id, .. } = e {
                    last_progress.insert(*id, i);
                }
            }
            let batch: Vec<Event> = batch
                .into_iter()
                .enumerate()
                .filter(|(i, e)| !matches!(e, Event::Progress { id, .. } if last_progress.get(id) != Some(i)))
                .map(|(_, e)| e)
                .collect();
            ui(move |app| {
                for e in batch {
                    app.apply(e);
                }
                app.render_queue_status();
            });
        }
    });
}

pub fn wire(app: &Rc<App>) {
    let q = app.ui.global::<Queue>();
    let a = app.clone();
    q.on_cancel(move |id| a.send(Command::Cancel(id as JobId)));
    let a = app.clone();
    q.on_cancel_all(move || a.send(Command::CancelAll));
    let a = app.clone();
    q.on_retry(move |id| a.retry(id as JobId));
    let a = app.clone();
    q.on_retry_all(move || {
        let ids: Vec<JobId> = a.m.failed.iter().map(|r| r.id as JobId).collect();
        for id in ids {
            a.retry(id);
        }
    });
    let a = app.clone();
    q.on_clear_done(move || {
        a.m.done.set_vec(Vec::new());
        a.render_queue_status();
    });
    let a = app.clone();
    q.on_show_in_log(move |id| a.show_job_in_log(id as JobId));

    let d = app.ui.global::<Dialogs>();
    let a = app.clone();
    d.on_exists_choice(move |choice, rest| {
        let choice = match choice {
            0 => OnExists::Skip,
            1 => OnExists::Overwrite,
            _ => OnExists::Rename,
        };
        if rest {
            a.st().exists_rest = Some(choice);
        }
        let next = a.st().exists_queue.pop_front();
        if let Some((id, _)) = next {
            a.send(Command::ResolveExists(id, choice));
        }
        a.next_exists();
    });
}

fn find(model: &VecModel<QueueRow>, id: JobId) -> Option<(usize, QueueRow)> {
    model.iter().enumerate().find(|(_, r)| r.id as JobId == id)
}

impl App {
    pub fn send(&self, c: Command) {
        if self.engine.send(c).is_err() {
            tracing::error!("transfer engine stopped");
        }
    }

    /// Queue the selection for download into the folder open in "This computer".
    pub fn copy_selection(self: &Rc<Self>) {
        let cmd = {
            let st = self.state.borrow();
            let Some(site) = &st.site else { return };
            copy_selection(&st.entries, &st.sel, &site.id, st.local_dir.clone())
        };
        let Some(cmd) = cmd else { return };
        // Workers look sites up by id; make sure an unsaved site is known to them.
        *self.sites.write().unwrap_or_else(|p| p.into_inner()) = self.all_sites();
        let r = self.ui.global::<Remote>();
        r.set_strip_state(2);
        r.set_strip_note("CHECKING".into());
        self.send(cmd);
        // Remember where this site's downloads went.
        let dir = self.state.borrow().local_dir.clone();
        let changed = {
            let mut st = self.st();
            let id = st.site.as_ref().map(|s| s.id.clone());
            match id.and_then(|id| st.config.sites.iter_mut().find(|s| s.id == id)) {
                Some(s) if s.download_dir.as_ref() != Some(&dir) => {
                    s.download_dir = Some(dir);
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.save_config();
        }
        self.st().sel.clear();
        self.render_selection();
    }

    fn retry(&self, id: JobId) {
        if let Some(j) = self.st().jobs.get_mut(&id) {
            j.finished = false;
        }
        if let Some((i, mut row)) = find(&self.m.failed, id) {
            self.m.failed.remove(i);
            row.state = STATE_QUEUED;
            row.error = "".into();
            row.speed = "queued".into();
            self.m.queue.push(row);
        }
        self.send(Command::Retry(id));
        self.render_queue_status();
    }

    fn apply(self: &Rc<Self>, e: Event) {
        match e {
            Event::Scanning { files, .. } => {
                self.ui
                    .global::<Remote>()
                    .set_strip_note(format!("SCANNING {files}").into());
            }
            Event::Queued(job) => {
                let remote_label = self.remote_label(&job.remote);
                let route = format!("{remote_label} → {}/", job.local_dir.display());
                self.st().jobs.insert(
                    job.id,
                    JobInfo {
                        route: route.clone(),
                        done: 0,
                        speed: 0,
                        running: false,
                        size: job.size,
                        finished: false,
                    },
                );
                self.m.queue.push(QueueRow {
                    id: job.id as i32,
                    route: route.into(),
                    progress: 0.0,
                    speed: "queued".into(),
                    eta: "—".into(),
                    state: STATE_QUEUED,
                    error: "".into(),
                    retryable: false,
                    fresh: true,
                });
            }
            Event::BatchQueued { count, .. } => {
                self.end_copy_busy();
                if count == 0 {
                    self.message("Nothing to copy", "The selected folders contain no files.", "");
                }
                // Fade the highlight on new rows.
                let app = self.clone();
                slint::Timer::single_shot(Duration::from_millis(1500), move || {
                    for i in 0..app.m.queue.row_count() {
                        if let Some(mut r) = app.m.queue.row_data(i).filter(|r| r.fresh) {
                            r.fresh = false;
                            app.m.queue.set_row_data(i, r);
                        }
                    }
                });
            }
            Event::Started(id) => {
                if let Some(j) = self.st().jobs.get_mut(&id) {
                    j.running = true;
                }
                self.update_row(id, |r| {
                    r.state = STATE_RUNNING;
                    r.speed = "starting".into();
                });
            }
            Event::Progress {
                id,
                done,
                total,
                bytes_per_sec,
            } => {
                if let Some(j) = self.st().jobs.get_mut(&id) {
                    j.done = done;
                    j.speed = bytes_per_sec;
                }
                self.update_row(id, |r| {
                    r.state = STATE_RUNNING;
                    r.progress = total.map(|t| done as f32 / t.max(1) as f32).unwrap_or(0.0);
                    r.speed = format::speed(bytes_per_sec).into();
                    r.eta = match total {
                        Some(t) if bytes_per_sec > 0 => format::eta(t.saturating_sub(done) / bytes_per_sec).into(),
                        _ => "—".into(),
                    };
                });
            }
            Event::Exists { id, local } => {
                self.update_row(id, |r| {
                    r.state = STATE_WAITING;
                    r.speed = "exists".into();
                });
                let rest = self.state.borrow().exists_rest;
                match rest {
                    Some(choice) => self.send(Command::ResolveExists(id, choice)),
                    None => {
                        self.st().exists_queue.push_back((id, local));
                        if self.ui.global::<Dialogs>().get_open() != 5 {
                            self.next_exists();
                        }
                    }
                }
            }
            Event::Done { id, local } => {
                let dir = local.parent().map(Path::to_path_buf);
                self.finish(id, STATE_DONE, "done", "");
                if let Some(dir) = dir {
                    self.refresh_local_if(&dir);
                    self.downloaded_to(&dir);
                }
            }
            Event::Skipped { id, .. } => self.finish(id, STATE_SKIPPED, "skipped", ""),
            Event::Cancelled(id) => self.finish(id, STATE_CANCELLED, "cancelled", "Cancelled"),
            Event::Failed { id, error, retryable } => {
                self.finish(id, STATE_FAILED, "failed", &error);
                self.update_failed(id, retryable);
                if retryable {
                    // A network failure probably means the browsing connection is gone too.
                    let status = self.state.borrow().status;
                    if status == crate::app::Status::Connected {
                        self.ping_browse();
                    }
                }
            }
            Event::NotEnoughSpace { needed, free, dir } => {
                self.end_copy_busy();
                let drive = self
                    .state
                    .borrow()
                    .drives
                    .iter()
                    .filter(|d| d.contains(&dir))
                    .max_by_key(|d| d.mount.as_os_str().len())
                    .map(|d| d.label.clone())
                    .unwrap_or_else(|| dir.display().to_string());
                self.message(
                    "Not enough space",
                    &format!(
                        "Not enough space on {drive}: needs {}, {} free.",
                        format::size(needed),
                        format::size(free)
                    ),
                    "",
                );
            }
            Event::CopyFailed { error } => {
                self.end_copy_busy();
                self.message("Couldn't start the copy", &error, "");
            }
        }
    }

    fn end_copy_busy(&self) {
        let r = self.ui.global::<Remote>();
        r.set_strip_state(0);
        r.set_strip_note("".into());
        self.render_selection();
    }

    /// Short "Media 1/Movies/x.mkv" form of a remote path.
    fn remote_label(&self, remote: &str) -> String {
        let st = self.state.borrow();
        let Some(site) = &st.site else {
            return remote.to_string();
        };
        let roots = crate::remote_view::roots_of(site);
        match ferry_core::guard::root_of(&roots, remote) {
            Some(r) if site.roots.is_empty() => remote.to_string().trim_start_matches(&r.path).to_string(),
            Some(r) => format!(
                "{}{}",
                r.label,
                remote.strip_prefix(r.path.trim_end_matches('/')).unwrap_or(remote)
            ),
            None => remote.to_string(),
        }
    }

    fn update_row(&self, id: JobId, f: impl FnOnce(&mut QueueRow)) {
        if let Some((i, mut r)) = find(&self.m.queue, id) {
            f(&mut r);
            self.m.queue.set_row_data(i, r);
        }
    }

    /// Move a job's row from the queue to Completed or Failed.
    fn finish(&self, id: JobId, state: i32, speed: &str, error: &str) {
        let row = find(&self.m.queue, id).map(|(i, r)| {
            self.m.queue.remove(i);
            r
        });
        let info = self.st().jobs.get_mut(&id).map(|j| {
            j.running = false;
            j.finished = true;
            j.speed = 0;
            j.clone()
        });
        let mut row = row.unwrap_or_else(|| QueueRow {
            id: id as i32,
            route: info.as_ref().map(|j| j.route.clone()).unwrap_or_default().into(),
            progress: 0.0,
            speed: "".into(),
            eta: "".into(),
            state,
            error: "".into(),
            retryable: false,
            fresh: false,
        });
        row.state = state;
        row.speed = speed.into();
        row.eta = "".into();
        row.error = error.into();
        row.fresh = false;
        if state == STATE_DONE {
            row.progress = 1.0;
        }
        if state == STATE_FAILED || state == STATE_CANCELLED {
            if let Some((i, _)) = find(&self.m.failed, id) {
                self.m.failed.remove(i);
            }
            self.m.failed.insert(0, row);
        } else {
            self.m.done.insert(0, row);
        }
    }

    fn update_failed(&self, id: JobId, retryable: bool) {
        if let Some((i, mut r)) = find(&self.m.failed, id) {
            r.retryable = retryable;
            self.m.failed.set_row_data(i, r);
        }
    }

    fn next_exists(&self) {
        let next = self.state.borrow().exists_queue.front().cloned();
        let d = self.ui.global::<Dialogs>();
        match next {
            Some((_, local)) => {
                let name = local
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let folder = local.parent().map(|p| p.display().to_string()).unwrap_or_default();
                d.set_title(format!("{name} already exists").into());
                d.set_body(format!("There's already a file with this name in {folder}.").into());
                d.set_check(false);
                d.set_open(5);
            }
            None => {
                if d.get_open() == 5 {
                    d.set_open(0);
                }
            }
        }
    }

    /// After a network failure in a transfer, check the browsing session still answers.
    fn ping_browse(self: &Rc<Self>) {
        let browse = self.browse.clone();
        let cwd = self.state.borrow().cwd.clone();
        crate::bridge::spawn(
            async move {
                match browse.lock().await.as_mut() {
                    Some(s) => s.stat(&cwd).await.map(|_| ()),
                    None => Ok(()),
                }
            },
            |app, r| {
                if let Err(e) = r
                    && e.is_retryable()
                {
                    app.connection_lost(e);
                }
            },
        );
    }

    pub fn render_queue_status(&self) {
        let q = self.ui.global::<Queue>();
        q.set_queued_count(self.m.queue.row_count() as i32);
        q.set_done_count(self.m.done.row_count() as i32);
        q.set_failed_count(self.m.failed.row_count() as i32);
        let st = self.state.borrow();
        let speed: u64 = st.jobs.values().filter(|j| j.running).map(|j| j.speed).sum();
        let left = time_left(
            st.jobs.values().filter(|j| !j.finished).map(|j| (j.size, j.done)),
            speed,
        );
        drop(st);
        let w = self.workers;
        q.set_status(format!("{w} worker{} · {}", if w == 1 { "" } else { "s" }, format::speed(speed)).into());
        q.set_eta(
            match left {
                Some((bytes, Some(secs))) => {
                    format!("{} left · done in {}", format::size(bytes), format::eta_words(secs))
                }
                Some((bytes, None)) => format!("{} left", format::size(bytes)),
                None => String::new(),
            }
            .into(),
        );
    }
}

/// Bytes still to download across the queue, and the seconds that takes at `speed`.
/// None when nothing is left or no size is known. Jobs without a known size are left out.
fn time_left(jobs: impl Iterator<Item = (Option<u64>, u64)>, speed: u64) -> Option<(u64, Option<u64>)> {
    let mut any = false;
    let bytes: u64 = jobs
        .filter_map(|(size, done)| size.map(|s| s.saturating_sub(done)))
        .inspect(|_| any = true)
        .sum();
    if !any || bytes == 0 {
        return None;
    }
    Some((bytes, (speed > 0).then(|| bytes.div_ceil(speed))))
}

#[cfg(test)]
mod tests {
    use super::time_left;

    #[test]
    fn time_left_for_the_queue() {
        // 10 MB file half done, 20 MB queued, one of unknown size: 25 MB left.
        let mb = 1_000_000;
        let jobs = [(Some(10 * mb), 5 * mb), (Some(20 * mb), 0), (None, 3 * mb)];
        assert_eq!(time_left(jobs.into_iter(), 5 * mb), Some((25 * mb, Some(5))));
        assert_eq!(time_left(jobs.into_iter(), 0), Some((25 * mb, None))); // not moving yet
        assert_eq!(time_left(std::iter::empty(), 5 * mb), None);
        assert_eq!(time_left([(Some(4), 4)].into_iter(), 1), None); // all done
    }
}
