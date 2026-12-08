//! UI logic that doesn't need the UI: selection rules, summaries, what Enter does,
//! and turning a selection into a copy command.

use std::collections::BTreeSet;
use std::path::PathBuf;

use ferry_core::RemoteEntry;
use ferry_core::transfer::Command;

/// Tile selection in the remote pane.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Selection {
    pub selected: BTreeSet<usize>,
    /// Last clicked tile: where Shift ranges start.
    pub anchor: Option<usize>,
    /// Keyboard focus.
    pub focus: Option<usize>,
}

impl Selection {
    pub fn click(&mut self, i: usize) {
        self.selected.clear();
        self.selected.insert(i);
        self.anchor = Some(i);
        self.focus = Some(i);
    }

    pub fn ctrl_click(&mut self, i: usize) {
        if !self.selected.remove(&i) {
            self.selected.insert(i);
        }
        self.anchor = Some(i);
        self.focus = Some(i);
    }

    /// Select from the anchor to `i` (either direction). With `add`, keep what was selected.
    pub fn shift_click(&mut self, i: usize, add: bool) {
        let a = self.anchor.unwrap_or(i);
        if !add {
            self.selected.clear();
        }
        self.selected.extend(a.min(i)..=a.max(i));
        self.anchor.get_or_insert(i);
        self.focus = Some(i);
    }

    pub fn select_all(&mut self, n: usize) {
        self.selected = (0..n).collect();
    }

    pub fn clear(&mut self) {
        self.selected.clear();
        self.anchor = None;
    }

    /// Arrow keys: move focus by `delta` within 0..n. `extend` = Shift: select the range.
    pub fn move_focus(&mut self, delta: isize, n: usize, extend: bool) {
        if n == 0 {
            return;
        }
        let from = self.focus.unwrap_or(0);
        let to = if self.focus.is_none() {
            0
        } else {
            (from as isize + delta).clamp(0, n as isize - 1) as usize
        };
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(from);
            }
            self.shift_click(to, false);
        } else {
            self.click(to);
        }
    }

    /// Space: toggle the focused tile.
    pub fn toggle_focus(&mut self) {
        if let Some(f) = self.focus {
            self.ctrl_click(f);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }
}

/// "1 selected · 14.6 GB", "3 selected · 42.1 GB", "2 folders, 1 file selected", or "".
pub fn summary(entries: &[RemoteEntry], sel: &Selection) -> String {
    let picked: Vec<&RemoteEntry> = sel.selected.iter().filter_map(|&i| entries.get(i)).collect();
    if picked.is_empty() {
        return String::new();
    }
    let dirs = picked.iter().filter(|e| e.is_dir()).count();
    let files = picked.len() - dirs;
    if dirs == 0 {
        let bytes: u64 = picked.iter().filter_map(|e| e.size).sum();
        return format!("{} selected · {}", picked.len(), crate::format::size(bytes));
    }
    let plural = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    if files == 0 {
        format!("{} selected", plural(dirs, "folder", "folders"))
    } else {
        format!(
            "{}, {} selected",
            plural(dirs, "folder", "folders"),
            plural(files, "file", "files")
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum EnterAction {
    Open(usize),
    Copy,
    Nothing,
}

/// Enter on a single selected folder opens it; with files (or several items) selected, copies.
pub fn enter_action(entries: &[RemoteEntry], sel: &Selection) -> EnterAction {
    match sel.selected.len() {
        0 => match sel.focus.and_then(|f| entries.get(f).map(|e| (f, e))) {
            Some((f, e)) if e.is_dir() => EnterAction::Open(f),
            _ => EnterAction::Nothing,
        },
        1 => {
            let i = *sel.selected.iter().next().unwrap_or(&0);
            match entries.get(i) {
                Some(e) if e.is_dir() => EnterAction::Open(i),
                Some(_) => EnterAction::Copy,
                None => EnterAction::Nothing,
            }
        }
        _ => EnterAction::Copy,
    }
}

/// The engine command that copies the selection into the open local folder, if anything is selected.
pub fn copy_selection(entries: &[RemoteEntry], sel: &Selection, site_id: &str, local_dir: PathBuf) -> Option<Command> {
    let items: Vec<RemoteEntry> = sel.selected.iter().filter_map(|&i| entries.get(i).cloned()).collect();
    if items.is_empty() {
        return None;
    }
    Some(Command::Copy {
        site_id: site_id.to_string(),
        items,
        local_dir,
    })
}

/// Parse the connect field: `sftp://user@host:port`, `ftps://…`, `ftp://…` (scheme optional: sftp).
/// What was typed in the Host box, reduced to the host name: a pasted URL such as
/// `https://user@host.example:2222/path/` gives `host.example` and port 2222.
pub fn clean_host(text: &str) -> (String, Option<u16>) {
    let mut t = text.trim();
    if let Some((_, rest)) = t.split_once("://") {
        t = rest;
    }
    t = t.split('/').next().unwrap_or_default();
    if let Some((_, rest)) = t.rsplit_once('@') {
        t = rest;
    }
    // host:port (but leave a bare IPv6 address alone)
    if t.matches(':').count() == 1
        && let Some((h, p)) = t.split_once(':')
    {
        return (h.to_string(), p.parse().ok());
    }
    (t.trim_start_matches('[').trim_end_matches(']').to_string(), None)
}

pub fn parse_connect(text: &str) -> Option<(ferry_core::Protocol, String, String, u16)> {
    use ferry_core::Protocol;
    let t = text.trim();
    let (proto, rest) = match t.split_once("://") {
        Some(("sftp", r)) => (Protocol::Sftp, r),
        Some(("ftps", r)) => (Protocol::Ftps, r),
        Some(("ftp", r)) => (Protocol::Ftp, r),
        Some(_) => return None,
        None => (Protocol::Sftp, t),
    };
    let rest = rest.split('/').next()?;
    let (user, hostport) = rest.rsplit_once('@')?;
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (hostport, proto.default_port()),
    };
    if user.is_empty() || host.is_empty() {
        return None;
    }
    Some((proto, user.to_string(), host.to_string(), port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferry_core::EntryKind;

    fn e(name: &str, dir: bool, size: u64) -> RemoteEntry {
        RemoteEntry {
            name: name.into(),
            path: format!("/m/{name}"),
            kind: if dir { EntryKind::Dir } else { EntryKind::File },
            size: (!dir).then_some(size),
            modified: None,
        }
    }

    #[test]
    fn host_box_takes_urls() {
        assert_eq!(
            clean_host(" psb23747.seedbox.io "),
            ("psb23747.seedbox.io".into(), None)
        );
        assert_eq!(
            clean_host("https://psb23747.seedbox.io/"),
            ("psb23747.seedbox.io".into(), None)
        );
        assert_eq!(
            clean_host("sftp://me@nas.lan:2222/media"),
            ("nas.lan".into(), Some(2222))
        );
        assert_eq!(clean_host("fe80::1"), ("fe80::1".into(), None));
    }

    #[test]
    fn selection_rules() {
        let mut s = Selection::default();
        s.click(2);
        assert_eq!(s.selected, [2].into());
        s.ctrl_click(4);
        assert_eq!(s.selected, [2, 4].into());
        s.ctrl_click(2);
        assert_eq!(s.selected, [4].into());
        // Shift range forwards and backwards from the anchor (last click: 2).
        s.click(3);
        s.shift_click(6, false);
        assert_eq!(s.selected, [3, 4, 5, 6].into());
        s.shift_click(1, false);
        assert_eq!(s.selected, [1, 2, 3].into());
        s.select_all(5);
        assert_eq!(s.selected.len(), 5);
        s.clear();
        assert!(s.is_empty());
    }

    #[test]
    fn keyboard_focus() {
        let mut s = Selection::default();
        s.move_focus(1, 10, false); // first press lands on 0
        assert_eq!(s.selected, [0].into());
        s.move_focus(4, 10, false);
        assert_eq!(s.selected, [4].into());
        s.move_focus(1, 10, true);
        s.move_focus(1, 10, true);
        assert_eq!(s.selected, [4, 5, 6].into());
        s.move_focus(100, 10, false);
        assert_eq!(s.focus, Some(9));
        s.toggle_focus();
        assert!(s.is_empty());
    }

    #[test]
    fn summaries() {
        let entries = vec![
            e("A", true, 0),
            e("B", true, 0),
            e("x.mkv", false, 14_600_000_000),
            e("y", false, 1),
        ];
        let mut s = Selection::default();
        assert_eq!(summary(&entries, &s), "");
        s.click(2);
        assert_eq!(summary(&entries, &s), "1 selected · 14.6 GB");
        s.select_all(4);
        assert_eq!(summary(&entries, &s), "2 folders, 2 files selected");
        s.click(0);
        assert_eq!(summary(&entries, &s), "1 folder selected");
    }

    #[test]
    fn enter_and_copy() {
        let entries = vec![e("Dir", true, 0), e("a.mkv", false, 5), e("b.mkv", false, 5)];
        let mut s = Selection::default();
        assert!(copy_selection(&entries, &s, "t", "/tmp".into()).is_none());
        assert_eq!(enter_action(&entries, &s), EnterAction::Nothing);
        s.click(0);
        assert_eq!(enter_action(&entries, &s), EnterAction::Open(0));
        s.click(1);
        s.ctrl_click(2);
        assert_eq!(enter_action(&entries, &s), EnterAction::Copy);
        let Some(Command::Copy {
            items,
            local_dir,
            site_id,
        }) = copy_selection(&entries, &s, "t", "/dl".into())
        else {
            panic!()
        };
        assert_eq!(items.len(), 2);
        assert_eq!(local_dir, PathBuf::from("/dl"));
        assert_eq!(site_id, "t");
    }

    #[test]
    fn connect_field() {
        use ferry_core::Protocol;
        assert_eq!(
            parse_connect("sftp://jc@media.lan:22"),
            Some((Protocol::Sftp, "jc".into(), "media.lan".into(), 22))
        );
        assert_eq!(
            parse_connect("ftps://u@nas"),
            Some((Protocol::Ftps, "u".into(), "nas".into(), 21))
        );
        assert_eq!(
            parse_connect("u@h:2222"),
            Some((Protocol::Sftp, "u".into(), "h".into(), 2222))
        );
        assert_eq!(parse_connect("http://u@h"), None);
        assert_eq!(parse_connect("nohost"), None);
    }
}
