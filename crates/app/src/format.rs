//! Sizes, dates and the drive ring, formatted like the design.

use std::time::SystemTime;

/// "14.6 GB": decimal units.
pub fn size(b: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 {
        format!("{b} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// "0.9 TB" style, one decimal always (drive switcher, cards).
pub fn size1(b: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn local(t: SystemTime) -> Option<jiff::ZonedDateTime> {
    let ts = jiff::Timestamp::try_from(t).ok()?;
    Some(ts.to_zoned_datetime(jiff::tz::TimeZone::system()))
}

fn this_year() -> i16 {
    local(SystemTime::now()).map(|z| z.year()).unwrap_or(0)
}

/// "Dec 6" (this year) or "Dec 6, 2024".
pub fn date(t: Option<SystemTime>) -> String {
    let Some(z) = t.and_then(local) else {
        return String::new();
    };
    let m = MONTHS[(z.month() as usize).saturating_sub(1) % 12];
    if z.year() == this_year() {
        format!("{m} {}", z.day())
    } else {
        format!("{m} {}, {}", z.day(), z.year())
    }
}

/// "Dec 6, 22:41" (this year) or "Dec 6, 2024".
pub fn date_time(t: Option<SystemTime>) -> String {
    let Some(z) = t.and_then(local) else {
        return String::new();
    };
    let m = MONTHS[(z.month() as usize).saturating_sub(1) % 12];
    if z.year() == this_year() {
        format!("{m} {}, {:02}:{:02}", z.day(), z.hour(), z.minute())
    } else {
        format!("{m} {}, {}", z.day(), z.year())
    }
}

/// "2:10", "1:02:03".
pub fn eta(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A rough duration in words, for estimates: "under a minute", "about 4 min", "about 1 h 12 min".
pub fn eta_words(secs: u64) -> String {
    if secs < 60 {
        return "under a minute".into();
    }
    let mins = secs.div_ceil(60);
    let (h, m) = (mins / 60, mins % 60);
    match (h, m) {
        (0, m) => format!("about {m} min"),
        (h, 0) => format!("about {h} h"),
        (h, m) => format!("about {h} h {m} min"),
    }
}

pub fn speed(bps: u64) -> String {
    format!("{}/s", size(bps))
}

/// SVG arc for the drive ring: a 56 x 56 box, radius 24 (8 px stroke), clockwise from the top.
pub fn ring_arc(used: f32) -> String {
    let used = used.clamp(0.0, 1.0);
    if used >= 0.999 {
        return "M 28 4 A 24 24 0 1 1 28 52 A 24 24 0 1 1 28 4".into();
    }
    let a = used * std::f32::consts::TAU;
    let (x, y) = (28.0 + 24.0 * a.sin(), 28.0 - 24.0 * a.cos());
    let large = if a > std::f32::consts::PI { 1 } else { 0 };
    format!("M 28 4 A 24 24 0 {large} 1 {x:.2} {y:.2}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eta_in_words() {
        assert_eq!(eta_words(30), "under a minute");
        assert_eq!(eta_words(250), "about 5 min");
        assert_eq!(eta_words(3600), "about 1 h");
        assert_eq!(eta_words(4320), "about 1 h 12 min");
    }

    #[test]
    fn sizes() {
        assert_eq!(size(14_600_000_000), "14.6 GB");
        assert_eq!(size(186_000_000_000), "186 GB");
        assert_eq!(size(512), "512 B");
        assert_eq!(size1(900_000_000_000), "900.0 GB");
        assert_eq!(eta(130), "2:10");
        assert_eq!(eta(3723), "1:02:03");
    }

    #[test]
    fn arcs() {
        assert_eq!(ring_arc(0.25), "M 28 4 A 24 24 0 0 1 52.00 28.00");
        assert!(ring_arc(0.75).contains(" 1 1 "));
    }
}
