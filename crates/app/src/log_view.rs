//! The Log tab: reads the day's log file, tails it, and filters by level and text.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use ferry_core::logging::{LogRecord, log_dir, log_files, parse_line};
use ferry_core::transfer::JobId;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::app::App;
use crate::bridge::{rt, spawn, ui};
use crate::{Log, LogLine, Queue};

/// Lines kept in memory for the reader.
const MAX_LINES: usize = 20_000;

#[derive(Default)]
pub struct LogState {
    pub records: VecDeque<LogRecord>,
    /// The file being shown and how far it has been read.
    pub file: Option<PathBuf>,
    pub offset: u64,
    /// Bytes after the last newline, waiting for the rest of the line.
    pub partial: String,
    pub files: Vec<(String, PathBuf)>,
}

pub fn wire(app: &Rc<App>) {
    let l = app.ui.global::<Log>();
    let a = app.clone();
    l.on_filter_changed(move || {
        let day = a.ui.global::<Log>().get_day() as usize;
        let want = a.log.borrow().files.get(day).map(|f| f.1.clone());
        if want != a.log.borrow().file {
            a.load_log(day);
        } else {
            a.render_log();
        }
    });
    let a = app.clone();
    l.on_copy(move || {
        let text: String =
            a.m.log
                .iter()
                .map(|l| format!("{} {} {}: {}\n", l.time, level_name(l.level), l.target, l.message))
                .collect();
        let n = a.m.log.row_count();
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            Ok(()) => a.ui.global::<Log>().set_note(format!("Copied {n} lines").into()),
            Err(e) => a.ui.global::<Log>().set_note(format!("Couldn't copy: {e}").into()),
        }
    });
    l.on_open_folder(|| {
        if let Some(dir) = log_dir() {
            let _ = std::fs::create_dir_all(&dir);
            if let Err(e) = std::process::Command::new("xdg-open").arg(&dir).spawn() {
                tracing::warn!("xdg-open: {e}");
            }
        }
    });

    app.refresh_log_days();
    app.load_log(0);
    tail(app.clone());
}

fn level_name(l: i32) -> &'static str {
    match l {
        0 => "ERROR",
        1 => "WARN",
        2 => "INFO",
        _ => "DEBUG",
    }
}

fn to_line(r: &LogRecord) -> LogLine {
    LogLine {
        time: r.clock().into(),
        level: (r.level as i32).min(3),
        target: r.target.clone().into(),
        message: r.message.clone().into(),
    }
}

/// Poll the open file every 500 ms for new lines (only while showing today's log).
fn tail(app: Rc<App>) {
    let timer = slint::Timer::default();
    let a = app.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), move || {
        if a.ui.global::<Log>().get_day() != 0 {
            return;
        }
        let (file, offset) = {
            let s = a.log.borrow();
            (s.file.clone(), s.offset)
        };
        // A new day started a new file.
        let newest = log_dir().and_then(|d| log_files(&d).into_iter().next()).map(|f| f.1);
        if newest.is_some() && newest != file {
            a.refresh_log_days();
            a.load_log(0);
            return;
        }
        let Some(file) = file else { return };
        rt().spawn(async move {
            let read = tokio::task::spawn_blocking(move || read_from(&file, offset)).await;
            if let Ok(Ok((text, end))) = read
                && !text.is_empty()
            {
                ui(move |app| app.append_log(text, end));
            }
        });
    });
    // Keep the timer alive for the life of the app.
    std::mem::forget(timer);
    drop(app);
}

fn read_from(path: &PathBuf, offset: u64) -> std::io::Result<(String, u64)> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let start = if len < offset { 0 } else { offset };
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok((String::from_utf8_lossy(&buf).into_owned(), start + buf.len() as u64))
}

impl App {
    fn refresh_log_days(&self) {
        let files = log_dir().map(|d| log_files(&d)).unwrap_or_default();
        let days: Vec<SharedString> = files
            .iter()
            .enumerate()
            .map(|(i, (d, _))| if i == 0 { format!("Today ({d})") } else { d.clone() }.into())
            .collect();
        self.ui
            .global::<Log>()
            .set_days(ModelRc::from(Rc::new(VecModel::from(days))));
        self.log.borrow_mut().files = files;
    }

    /// Load a whole day's file (newest first list index).
    fn load_log(self: &Rc<Self>, day: usize) {
        let Some((_, path)) = self.log.borrow().files.get(day).cloned() else {
            self.ui.global::<Log>().set_note("No log yet".into());
            return;
        };
        let p = path.clone();
        spawn(
            async move { tokio::task::spawn_blocking(move || read_from(&p, 0)).await },
            move |app, r| {
                {
                    let mut s = app.log.borrow_mut();
                    s.records.clear();
                    s.partial.clear();
                    s.file = Some(path);
                    s.offset = 0;
                }
                if let Ok(Ok((text, end))) = r {
                    app.append_log(text, end);
                }
                app.render_log();
            },
        );
    }

    /// Add newly read text; push matching lines straight into the visible model.
    fn append_log(&self, text: String, end: u64) {
        let (level, search) = {
            let l = self.ui.global::<Log>();
            (l.get_level(), l.get_search().to_string())
        };
        let mut s = self.log.borrow_mut();
        s.offset = end;
        let mut all = std::mem::take(&mut s.partial);
        all.push_str(&text);
        let complete = all.ends_with('\n');
        let mut lines: Vec<&str> = all.lines().collect();
        if !complete {
            s.partial = lines.pop().unwrap_or_default().to_string();
        }
        let mut fresh = Vec::new();
        for line in lines {
            if let Some(r) = parse_line(line) {
                if (r.level as i32) <= level && r.matches(&search) {
                    fresh.push(to_line(&r));
                }
                s.records.push_back(r);
            }
        }
        while s.records.len() > MAX_LINES {
            s.records.pop_front();
        }
        drop(s);
        for l in fresh {
            self.m.log.push(l);
        }
        let over = self.m.log.row_count().saturating_sub(MAX_LINES);
        for _ in 0..over {
            self.m.log.remove(0);
        }
        self.update_log_note();
    }

    pub fn render_log(&self) {
        let (level, search) = {
            let l = self.ui.global::<Log>();
            (l.get_level(), l.get_search().to_string())
        };
        let lines: Vec<LogLine> = self
            .log
            .borrow()
            .records
            .iter()
            .filter(|r| (r.level as i32) <= level && r.matches(&search))
            .map(to_line)
            .collect();
        self.m.log.set_vec(lines);
        self.update_log_note();
    }

    fn update_log_note(&self) {
        let total = self.log.borrow().records.len();
        let shown = self.m.log.row_count();
        self.ui
            .global::<Log>()
            .set_note(format!("{shown} of {total} lines").into());
    }

    /// Failed row → the Log tab, filtered to that job, all levels.
    pub fn show_job_in_log(self: &Rc<Self>, id: JobId) {
        let l = self.ui.global::<Log>();
        l.set_search(format!("id={id}").into());
        l.set_level(3);
        l.set_day(0);
        self.ui.global::<Queue>().set_tab(3);
        self.render_log();
    }
}
