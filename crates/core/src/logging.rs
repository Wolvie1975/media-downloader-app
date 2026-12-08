//! Logging: stderr plus a daily rolling file in `~/.local/state/ferry/logs`, kept for 7 days,
//! and a parser for the file's lines (the app's log reader).
//!
//! Secrets never reach the log: they travel as `Redacted`, which prints `***`.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

pub const KEEP_DAYS: u64 = 7;
const PREFIX: &str = "ferry.";
const SUFFIX: &str = ".log";

/// `~/.local/state/ferry/logs` (falls back to `~/.local/share/ferry/logs`).
pub fn log_dir() -> Option<PathBuf> {
    let d = directories::ProjectDirs::from("", "", "ferry")?;
    let base = d
        .state_dir()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| d.data_local_dir().to_path_buf());
    Some(base.join("logs"))
}

/// Keeps the background log writer alive; drop it at exit to flush.
pub struct LogGuard(#[allow(dead_code)] Option<tracing_appender::non_blocking::WorkerGuard>);

/// Set up logging. `FERRY_LOG` sets the level for both outputs (default `info`).
pub fn init() -> LogGuard {
    let filter = || EnvFilter::try_from_env("FERRY_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(filter());

    let mut guard = None;
    let file = log_dir().and_then(|dir| {
        std::fs::create_dir_all(&dir).ok()?;
        prune(&dir, KEEP_DAYS, SystemTime::now());
        let appender = tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("ferry")
            .filename_suffix("log")
            .max_log_files(KEEP_DAYS as usize)
            .build(&dir)
            .ok()?;
        let (writer, g) = tracing_appender::non_blocking(appender);
        guard = Some(g);
        Some(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(writer)
                .with_filter(filter()),
        )
    });
    let _ = tracing_subscriber::registry().with(stderr).with(file).try_init();
    LogGuard(guard)
}

use tracing_subscriber::Layer;

/// Log files, newest first: (day "YYYY-MM-DD", path).
pub fn log_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let day = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?.to_string();
            parse_day(&day)?;
            Some((day, e.path()))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v
}

/// Days since the epoch for "YYYY-MM-DD".
fn parse_day(day: &str) -> Option<i64> {
    let mut it = day.split('-');
    let (y, m, d): (i64, i64, i64) = (
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
    );
    if it.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Civil date to days (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

/// Delete log files whose day is more than `keep_days` before `now`.
pub fn prune(dir: &Path, keep_days: u64, now: SystemTime) -> usize {
    let today = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs() as i64
        / 86_400;
    let mut removed = 0;
    for (day, path) in log_files(dir) {
        if let Some(d) = parse_day(&day)
            && today - d > keep_days as i64
            && std::fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
    Trace = 4,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRecord {
    /// As written: "2026-12-08T14:02:11.123456Z".
    pub time: String,
    pub level: Level,
    pub target: String,
    /// Message and fields: "download failed id=7 remote=/x".
    pub message: String,
}

impl LogRecord {
    /// "14:02:11" (UTC, as in the file).
    pub fn clock(&self) -> &str {
        self.time
            .split('T')
            .nth(1)
            .map(|t| t.get(..8).unwrap_or(t))
            .unwrap_or(&self.time)
    }

    /// Case-insensitive substring match; `key=value` searches match a whole field.
    pub fn matches(&self, search: &str) -> bool {
        let s = search.trim();
        if s.is_empty() {
            return true;
        }
        if s.contains('=') && !s.contains(' ') {
            return self.message.split_whitespace().any(|t| t == s);
        }
        let s = s.to_lowercase();
        self.message.to_lowercase().contains(&s) || self.target.to_lowercase().contains(&s)
    }
}

/// Parse one line of the log file: `<time> <LEVEL> <target>: <message>`.
pub fn parse_line(line: &str) -> Option<LogRecord> {
    let line = line.trim_end();
    let (time, rest) = line.split_once(' ')?;
    if !time.contains('T') {
        return None;
    }
    let rest = rest.trim_start();
    let (level, rest) = rest.split_once(' ')?;
    let level = match level {
        "ERROR" => Level::Error,
        "WARN" => Level::Warn,
        "INFO" => Level::Info,
        "DEBUG" => Level::Debug,
        "TRACE" => Level::Trace,
        _ => return None,
    };
    let (target, message) = rest.trim_start().split_once(": ")?;
    Some(LogRecord {
        time: time.into(),
        level,
        target: target.into(),
        message: message.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_level_and_tricky_messages() {
        for (word, level) in [
            ("ERROR", Level::Error),
            ("WARN", Level::Warn),
            ("INFO", Level::Info),
            ("DEBUG", Level::Debug),
            ("TRACE", Level::Trace),
        ] {
            let line = format!("2026-12-08T14:02:11.123456Z {word:>5} ferry_core::transfer: a  b = c id=7");
            let r = parse_line(&line).unwrap();
            assert_eq!(r.level, level);
            assert_eq!(r.target, "ferry_core::transfer");
            assert_eq!(r.message, "a  b = c id=7");
            assert_eq!(r.clock(), "14:02:11");
        }
        assert!(parse_line("not a log line").is_none());
        assert!(parse_line("").is_none());
    }

    #[test]
    fn field_search_matches_whole_tokens() {
        let r = parse_line("2026-12-08T14:02:11Z ERROR ferry_core::transfer: download failed id=70 remote=/x").unwrap();
        assert!(r.matches("id=70"));
        assert!(!r.matches("id=7"));
        assert!(r.matches("FAILED"));
        assert!(r.matches("transfer"));
    }

    #[test]
    fn retention() {
        let d = tempfile::tempdir().unwrap();
        for day in ["2026-11-20", "2026-11-30", "2026-12-01", "2026-12-08"] {
            std::fs::write(d.path().join(format!("ferry.{day}.log")), "x").unwrap();
        }
        std::fs::write(d.path().join("other.txt"), "x").unwrap();
        // 2026-12-08 12:00 UTC
        let now =
            SystemTime::UNIX_EPOCH + Duration::from_secs(parse_day("2026-12-08").unwrap() as u64 * 86_400 + 43_200);
        assert_eq!(prune(d.path(), 7, now), 2);
        let left: Vec<_> = log_files(d.path()).into_iter().map(|(day, _)| day).collect();
        assert_eq!(left, ["2026-12-08", "2026-12-01"]);
        assert!(d.path().join("other.txt").exists());
    }

    #[test]
    fn days() {
        assert_eq!(parse_day("1970-01-01"), Some(0));
        assert_eq!(parse_day("2026-12-08"), Some(20_795));
        assert_eq!(parse_day("2026-13-01"), None);
    }
}
